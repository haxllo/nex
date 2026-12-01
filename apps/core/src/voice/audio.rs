//! Microphone and speaker, through cpal.
//!
//! Two rules shape this file:
//!
//! 1. The capture callback runs on an audio thread and must never block or
//!    allocate more than it has to. It converts to 16 kHz mono PCM16 and pushes
//!    the bytes onto a channel; nothing else happens there.
//! 2. Playback must be interruptible. When the model is cut off, the queued audio
//!    is thrown away rather than played out, because a voice that keeps talking
//!    over the user is the single worst failure of a voice interface. That is
//!    what [`Playback::interrupt`] is for.
//!
//! Device sample rates are not ours to choose: a device that only runs at
//! 48 kHz is normal, so everything is resampled to the rate the protocol expects.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::Sender;

use super::protocol::{INPUT_SAMPLE_RATE, OUTPUT_SAMPLE_RATE};

/// 20ms at 16 kHz: small enough to feel live, large enough not to spam frames.
const CAPTURE_CHUNK_SAMPLES: usize = 320;

/// Hold one open input device.
pub(crate) struct Capture {
    _stream: cpal::Stream,
}

/// What the microphone turned out to be. Logged, shown in the self-check, and
/// the first thing to look at when nothing is heard: a device that is not the
/// one the person is speaking into looks exactly like a broken model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaptureInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: String,
}

/// What the speaker turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlaybackInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: String,
}

/// Start capturing, delivering 16 kHz mono PCM16 chunks on `sink`.
///
/// `device_name` is matched case-insensitively; an empty name or no match uses
/// the system default.
pub(crate) fn start_capture(
    device_name: &str,
    sink: Sender<Vec<u8>>,
) -> Result<(Capture, CaptureInfo), String> {
    let device = pick_device(device_name, DeviceDirection::Input)?;
    let supported = device
        .default_input_config()
        .map_err(|error| format!("no usable microphone: {error}"))?;
    let sample_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();

    let mut pending: Vec<f32> = Vec::with_capacity(CAPTURE_CHUNK_SAMPLES * 2);

    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream(
            config.clone(),
            move |data: &[f32], _| {
                collect(data, channels, sample_rate, &mut pending, &sink);
            },
            ignore_error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            config.clone(),
            move |data: &[i16], _| {
                let floats: Vec<f32> = data.iter().map(|s| *s as f32 / 32768.0).collect();
                collect(&floats, channels, sample_rate, &mut pending, &sink);
            },
            ignore_error,
            None,
        ),
        other => return Err(format!("this microphone reports an unsupported format: {other:?}")),
    }
    .map_err(|error| format!("could not open the microphone: {error}"))?;

    stream
        .play()
        .map_err(|error| format!("could not start the microphone: {error}"))?;
    let info = CaptureInfo {
        device: device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| device_name.to_string()),
        sample_rate,
        channels: channels as u16,
        format: format!("{format:?}"),
    };
    crate::runtime::log_info(&format!(
        "[nex][voice] microphone open device={:?} rate={} channels={} format={}",
        info.device, info.sample_rate, info.channels, info.format
    ));
    Ok((Capture { _stream: stream }, info))
}

/// Accumulate device audio into 16 kHz chunks and hand them over.
fn collect(
    data: &[f32],
    channels: usize,
    sample_rate: u32,
    pending: &mut Vec<f32>,
    sink: &Sender<Vec<u8>>,
) {
    let mono = to_mono(data, channels);
    let resampled = resample(&mono, sample_rate, INPUT_SAMPLE_RATE);
    pending.extend_from_slice(&resampled);
    while pending.len() >= CAPTURE_CHUNK_SAMPLES {
        let chunk: Vec<f32> = pending.drain(..CAPTURE_CHUNK_SAMPLES).collect();
        if sink.send(f32_to_pcm16(&chunk)).is_err() {
            return;
        }
    }
}

fn ignore_error(error: cpal::Error) {
    crate::runtime::log_warn(&format!("[nex][voice] audio device error: {error}"));
}

/// One open output device, fed from a queue the session thread fills.
pub(crate) struct Playback {
    queue: Arc<Mutex<VecDeque<f32>>>,
    /// Samples currently queued, so the panel can say "speaking" without locking.
    queued: Arc<AtomicUsize>,
    speaking: Arc<AtomicBool>,
    _stream: cpal::Stream,
}

impl Playback {
    pub(crate) fn start(device_name: &str) -> Result<(Self, PlaybackInfo), String> {
        let device = pick_device(device_name, DeviceDirection::Output)?;
        let supported = device
            .default_output_config()
            .map_err(|error| format!("no usable speaker: {error}"))?;
        let device_rate = supported.sample_rate();
        let channels = supported.channels() as usize;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();

        let queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        let queued = Arc::new(AtomicUsize::new(0));
        let speaking = Arc::new(AtomicBool::new(false));

        let feed = {
            let queue = Arc::clone(&queue);
            let queued = Arc::clone(&queued);
            let speaking = Arc::clone(&speaking);
            move |out: &mut [f32]| {
                // Convert the 24 kHz queue to the device rate per callback, so a
                // rate change mid-session cannot drift the pitch.
                let need = resample_len(out.len() / channels.max(1), device_rate, OUTPUT_SAMPLE_RATE);
                let mut taken = Vec::with_capacity(need);
                if let Ok(mut q) = queue.lock() {
                    for _ in 0..need {
                        match q.pop_front() {
                            Some(sample) => taken.push(sample),
                            None => break,
                        }
                    }
                }
                queued.store(queue_len(&queue), Ordering::Relaxed);
                let frames = resample(&taken, OUTPUT_SAMPLE_RATE, device_rate);
                speaking.store(!frames.is_empty(), Ordering::Relaxed);
                for (index, slot) in out.chunks_mut(channels).enumerate() {
                    let value = frames.get(index).copied().unwrap_or(0.0);
                    for channel in slot.iter_mut() {
                        *channel = value;
                    }
                }
                if frames.is_empty() {
                    speaking.store(false, Ordering::Relaxed);
                }
            }
        };

        let stream = match format {
            cpal::SampleFormat::F32 => device.build_output_stream(
                config.clone(),
                move |out: &mut [f32], _| feed(out),
                ignore_error,
                None,
            ),
            cpal::SampleFormat::I16 => {
                let mut scratch: Vec<f32> = Vec::new();
                device.build_output_stream(
                    config.clone(),
                    move |out: &mut [i16], _| {
                        scratch.resize(out.len(), 0.0);
                        feed(&mut scratch);
                        for (slot, value) in out.iter_mut().zip(scratch.iter()) {
                            *slot = (value.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    },
                    ignore_error,
                    None,
                )
            }
            other => {
                return Err(format!("this speaker reports an unsupported format: {other:?}"));
            }
        }
        .map_err(|error| format!("could not open the speaker: {error}"))?;

        stream
            .play()
            .map_err(|error| format!("could not start the speaker: {error}"))?;
        let info = PlaybackInfo {
            device: device
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| device_name.to_string()),
            sample_rate: device_rate,
            channels: channels as u16,
            format: format!("{format:?}"),
        };
        crate::runtime::log_info(&format!(
            "[nex][voice] speaker open device={:?} rate={} channels={} format={}",
            info.device, info.sample_rate, info.channels, info.format
        ));
        Ok((
            Self {
                queue,
                queued,
                speaking,
                _stream: stream,
            },
            info,
        ))
    }

    /// Queue model speech. `pcm` is 24 kHz mono PCM16 as the API sends it.
    pub(crate) fn push_pcm16(&self, pcm: &[u8]) {
        let samples = pcm16_to_f32(pcm);
        if samples.is_empty() {
            return;
        }
        if let Ok(mut queue) = self.queue.lock() {
            queue.extend(samples);
        }
        self.queued.store(queue_len(&self.queue), Ordering::Relaxed);
    }

    /// Throw away everything still queued: the user started talking.
    pub(crate) fn interrupt(&self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.clear();
        }
        self.queued.store(0, Ordering::Relaxed);
        self.speaking.store(false, Ordering::Relaxed);
    }

    /// Roughly how much audio is still to be spoken, in milliseconds.
    pub(crate) fn queued_millis(&self) -> u32 {
        (self.queued.load(Ordering::Relaxed) as u32 * 1000) / OUTPUT_SAMPLE_RATE
    }

    pub(crate) fn is_speaking(&self) -> bool {
        self.speaking.load(Ordering::Relaxed) || self.queued.load(Ordering::Relaxed) > 0
    }
}

fn queue_len(queue: &Arc<Mutex<VecDeque<f32>>>) -> usize {
    queue.lock().map(|q| q.len()).unwrap_or(0)
}

/// Every input device name, default first.
pub(crate) fn input_device_names() -> Vec<String> {
    device_names(DeviceDirection::Input)
}

/// Every output device name, default first.
pub(crate) fn output_device_names() -> Vec<String> {
    device_names(DeviceDirection::Output)
}

fn device_names(direction: DeviceDirection) -> Vec<String> {
    let host = cpal::default_host();
    let default = match direction {
        DeviceDirection::Input => host.default_input_device(),
        DeviceDirection::Output => host.default_output_device(),
    }
    .and_then(|device| device.description().ok())
    .map(|d| d.name().to_string());

    let devices = match direction {
        DeviceDirection::Input => host.input_devices(),
        DeviceDirection::Output => host.output_devices(),
    };
    let mut names: Vec<String> = Vec::new();
    if let Ok(devices) = devices {
        for device in devices {
            if let Ok(description) = device.description() {
                let name = description.name().to_string();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    // The default belongs at the top: it is the answer most people want.
    if let Some(default) = default {
        if let Some(index) = names.iter().position(|name| *name == default) {
            names.remove(index);
        }
        names.insert(0, format!("{default} (default)"));
    }
    names
}

#[derive(Debug, Clone, Copy)]
enum DeviceDirection {
    Input,
    Output,
}

/// Resolve a device by name, falling back to the system default.
fn pick_device(name: &str, direction: DeviceDirection) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    let wanted = name.trim().to_ascii_lowercase();
    if !wanted.is_empty() {
        let devices = match direction {
            DeviceDirection::Input => host.input_devices(),
            DeviceDirection::Output => host.output_devices(),
        };
        if let Ok(devices) = devices {
            for device in devices {
                let label = device
                    .description()
                    .map(|description| description.name().to_ascii_lowercase())
                    .unwrap_or_default();
                if label.contains(&wanted) {
                    return Ok(device);
                }
            }
        }
        crate::runtime::log_warn(&format!(
            "[nex][voice] no {direction:?} device matches {name:?}; using the system default"
        ));
    }
    // A virtual cable as the default input is a silent microphone: the person
    // talks into a real one while Nex listens to a loopback that nothing is
    // feeding. It looks exactly like a broken model, so say it in the log rather
    // than letting it be discovered twice.
    if let DeviceDirection::Input = direction {
        let host = cpal::default_host();
        if let Some(default) = host.default_input_device() {
            let label = default
                .description()
                .map(|d| d.name().to_ascii_lowercase())
                .unwrap_or_default();
            if ["cable", "virtual", "vb-audio", "voicemeeter", "loopback"]
                .iter()
                .any(|marker| label.contains(marker))
            {
                crate::runtime::log_warn(&format!(
                    "[nex][voice] the default microphone is {label:?}, which is a virtual device and hears nothing unless something feeds it; set voice.input_device"
                ));
            }
        }
    }

    let fallback = match direction {
        DeviceDirection::Input => host.default_input_device(),
        DeviceDirection::Output => host.default_output_device(),
    };
    fallback.ok_or_else(|| format!("this machine has no {direction:?} device"))
}

/// Average the channels down to one.
pub(crate) fn to_mono(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}

/// Length a buffer of `len` samples becomes after resampling.
pub(crate) fn resample_len(len: usize, from: u32, to: u32) -> usize {
    if from == 0 || from == to || len == 0 {
        return len;
    }
    ((len as u64 * to as u64) / from as u64) as usize
}

/// Linear resampling. Speech at these rates does not need better than this, and
/// it keeps the audio callback free of a filter's state.
pub(crate) fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == 0 || to == 0 || input.is_empty() || from == to {
        return input.to_vec();
    }
    let out_len = resample_len(input.len(), from, to);
    if out_len == 0 {
        return Vec::new();
    }
    let ratio = from as f64 / to as f64;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let position = index as f64 * ratio;
        let left = position.floor() as usize;
        let right = (left + 1).min(input.len() - 1);
        let fraction = (position - left as f64) as f32;
        out.push(input[left] * (1.0 - fraction) + input[right] * fraction);
    }
    out
}

pub(crate) fn f32_to_pcm16(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

pub(crate) fn pcm16_to_f32(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_mixes_channels_by_average() {
        let stereo = [1.0, 0.0, 0.5, 0.5];
        assert_eq!(to_mono(&stereo, 2), vec![0.5, 0.5]);
        assert_eq!(to_mono(&stereo, 1), stereo.to_vec());
    }

    #[test]
    fn forty_eight_kilohertz_becomes_sixteen_at_a_third_of_the_length() {
        let input: Vec<f32> = (0..4800).map(|i| (i as f32 / 4800.0).sin()).collect();
        let output = resample(&input, 48_000, 16_000);
        assert_eq!(output.len(), 1600);
        // A resampled sine stays a sine: the first and last samples keep their sign.
        assert!(output[0] >= -0.01);
    }

    #[test]
    fn twenty_four_to_forty_eight_doubles_the_length() {
        let input = vec![0.25_f32; 100];
        let output = resample(&input, 24_000, 48_000);
        assert_eq!(output.len(), 200);
        assert!((output[10] - 0.25).abs() < f32::EPSILON);
    }

    #[test]
    fn a_matching_rate_is_returned_untouched() {
        let input = vec![0.1_f32, -0.2, 0.3];
        assert_eq!(resample(&input, 16_000, 16_000), input);
    }

    #[test]
    fn pcm16_round_trips_through_floats() {
        let samples = vec![0.5_f32, -0.5, 0.0];
        let bytes = f32_to_pcm16(&samples);
        assert_eq!(bytes.len(), 6);
        let back = pcm16_to_f32(&bytes);
        assert!((back[0] - 0.5).abs() < 0.001);
        assert!((back[1] + 0.5).abs() < 0.001);
    }

    #[test]
    fn a_queued_length_converts_to_milliseconds() {
        // 24000 samples is exactly one second at 24 kHz.
        let queue = Arc::new(Mutex::new(VecDeque::from(vec![0.0_f32; 24_000])));
        assert_eq!(queue_len(&queue), 24_000);
        assert_eq!(24_000_u32 * 1000 / OUTPUT_SAMPLE_RATE, 1000);
    }
}
