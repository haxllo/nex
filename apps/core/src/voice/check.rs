//! A hardware self-check for the voice path.
//!
//! Everything here answers a question that a log line cannot: does this machine
//! have a microphone, is it the one the user is speaking into, does it deliver
//! samples, and does the speaker play sound. Run with `NexUIProcess.exe
//! --voice-check`.
//!
//! This exists because "nothing happens" covers four different faults - no
//! device, muted device, wrong device, silent model - and telling them apart
//! from a running app is guesswork.

use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};

use super::audio::{Playback, f32_to_pcm16, start_capture};
use super::protocol::OUTPUT_SAMPLE_RATE;
use crate::config::{Config, load as load_config};

/// Bytes of level measurement: 3 seconds is enough to say a word into.
const LISTEN_FOR: Duration = Duration::from_secs(3);

pub(crate) fn run() -> String {
    let config = load_config(None).unwrap_or_default();
    let mut out = String::new();
    out.push_str("Nex voice check\n===============\n\n");

    out.push_str(&settings_summary(&config));
    out.push_str("\nDevices\n-------\n");
    out.push_str(&list_devices());
    out.push_str("\nMicrophone\n----------\n");
    out.push_str(&capture_probe(&config.voice.input_device));
    out.push_str("\nSpeaker\n-------\n");
    out.push_str(&playback_probe(&config.voice.output_device));
    out
}

/// Ask the model something in text and play its answer.
///
/// This is the one half of the loop that can be proven without a person: it
/// exercises the same session, the same tool declarations and the same speaker
/// as a spoken turn. If `--voice-say` answers out loud, then "it does not talk
/// back" is a microphone problem, not a playback one, and that narrows the fault
/// in one step.
pub(crate) fn say(text: &str) -> String {
    let config = load_config(None).unwrap_or_default();
    let key = super::runtime::resolve_key(&config.voice);
    if key.is_empty() {
        return "No voice API key: set voice.api_key in config.toml or NEX_VOICE_API_KEY.".to_string();
    }
    let tools = super::tools::declarations();
    let instruction = super::instruction(&config);
    let mut out = String::new();

    let mut session = match super::session::Session::connect(
        &key,
        &config.voice.model,
        &config.voice.voice,
        &instruction,
        tools,
    ) {
        Ok(session) => session,
        Err(error) => return format!("The session could not open: {error}"),
    };
    out.push_str(&format!("model {}
", config.voice.model));

    let (playback, info) = match Playback::start(&config.voice.output_device) {
        Ok(opened) => opened,
        Err(error) => return format!("The speaker could not open: {error}"),
    };
    out.push_str(&format!("speaker {}
", info.device));

    if let Err(error) = session.commands.send(super::session::Command::Text(text.to_string())) {
        return format!("The question could not be sent: {error}");
    }

    let deadline = Instant::now() + Duration::from_secs(25);
    let mut last_event = Instant::now();
    let mut audio_bytes = 0usize;
    let mut transcript = String::new();
    let mut tool_calls = 0usize;
    while Instant::now() < deadline {
        match session.events.recv_timeout(Duration::from_millis(300)) {
            Ok(super::session::Event::Audio(pcm)) => {
                audio_bytes += pcm.len();
                playback.push_pcm16(&pcm);
                last_event = Instant::now();
            }
            Ok(super::session::Event::Said(line)) => transcript.push_str(&line),
            Ok(super::session::Event::Heard(line)) => {
                out.push_str(&format!("heard back: {line}
"));
            }
            Ok(super::session::Event::ToolCalls(calls)) => {
                tool_calls += calls.len();
                for call in calls {
                    out.push_str(&format!("tool call: {} {:?}
", call.name, call.args));
                }
            }
            Ok(super::session::Event::Closed(reason)) => {
                out.push_str(&format!("session closed: {reason}
"));
                break;
            }
            Ok(_) => {}
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(_) => break,
        }
        // Stop when the answer has clearly finished: audio arrived, then a
        // quiet gap. Breaking on the first frame cut the answer off after one
        // sample, which is how this check first reported success on 2 bytes.
        if audio_bytes > 0 && last_event.elapsed() > Duration::from_millis(1500) {
            break;
        }
    }

    out.push_str(&format!(
        "audio received     {} bytes ({:.1} s at 24 kHz)
still queued       {} ms
tool calls         {}
transcript         {}
",
        audio_bytes,
        audio_bytes as f32 / (OUTPUT_SAMPLE_RATE as f32 * 2.0),
        playback.queued_millis(),
        tool_calls,
        if transcript.trim().is_empty() { "(none)" } else { transcript.trim() }
    ));
    out.push_str(if audio_bytes > 0 {
        "verdict            OK - the model answered with audio and it was played
"
    } else {
        "verdict            NO AUDIO - the model sent no speech; check model and voice names
"
    });
    out
}

fn settings_summary(config: &Config) -> String {
    let key = super::runtime::resolve_key(&config.voice);
    format!(
        "enabled            {}\nmodel              {}\nvoice              {}\nlisten_on_show     {}\nidle_close_secs    {}\napi key            {}\n\n",
        config.voice.enabled,
        config.voice.model,
        config.voice.voice,
        config.voice.listen_on_show,
        config.voice.idle_close_secs,
        if key.is_empty() {
            "MISSING - set voice.api_key or NEX_VOICE_API_KEY".to_string()
        } else {
            format!("present ({} chars, ending {})", key.len(), tail(&key))
        }
    )
}

fn tail(key: &str) -> String {
    key.chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn list_devices() -> String {
    let host = cpal::default_host();
    let default_in = host
        .default_input_device()
        .and_then(|device| device.description().ok())
        .map(|d| d.name().to_string());
    let default_out = host
        .default_output_device()
        .and_then(|device| device.description().ok())
        .map(|d| d.name().to_string());

    let mut out = String::new();
    out.push_str(&format!(
        "default input      {}\ndefault output     {}\n",
        default_in.unwrap_or_else(|| "NONE".to_string()),
        default_out.unwrap_or_else(|| "NONE".to_string())
    ));
    if let Ok(devices) = host.input_devices() {
        for device in devices {
            if let Ok(description) = device.description() {
                out.push_str(&format!("input              {}\n", description.name()));
            }
        }
    }
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            if let Ok(description) = device.description() {
                out.push_str(&format!("output             {}\n", description.name()));
            }
        }
    }
    out
}

/// Open the microphone, measure what arrives for a few seconds, and say whether
/// it heard anything at all.
fn capture_probe(device_name: &str) -> String {
    let (tx, rx) = crossbeam_channel::unbounded();
    let (capture, info) = match start_capture(device_name, tx) {
        Ok(opened) => opened,
        Err(error) => return format!("FAILED to open: {error}\n"),
    };

    let started = Instant::now();
    let mut chunks = 0usize;
    let mut bytes = 0usize;
    let mut peak = 0.0f32;
    let mut sum_squares = 0.0f64;
    let mut samples = 0usize;
    while started.elapsed() < LISTEN_FOR {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(200)) {
            chunks += 1;
            bytes += chunk.len();
            for pair in chunk.chunks_exact(2) {
                let value = i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0;
                peak = peak.max(value.abs());
                sum_squares += (value as f64) * (value as f64);
                samples += 1;
            }
        }
    }
    drop(capture);

    let rms = if samples == 0 {
        0.0
    } else {
        (sum_squares / samples as f64).sqrt() as f32
    };
    let verdict = if bytes == 0 {
        "NOTHING ARRIVED - the device opened but delivered no samples"
    } else if peak < 0.002 {
        "SILENT - samples arrive but all near zero: muted, or the wrong device"
    } else if peak < 0.05 {
        "QUIET - a little signal; speak up to check"
    } else {
        "OK - audio is arriving"
    };

    format!(
        "device             {}\nrate               {} Hz\nchannels           {}\nformat             {}\nchunks in 3s       {}\nbytes              {}\nrms                {:.4}\npeak               {:.4}\nverdict            {}\n",
        info.device, info.sample_rate, info.channels, info.format, chunks, bytes, rms, peak, verdict
    )
}

/// Play a short tone, so the speaker is proven rather than assumed.
fn playback_probe(device_name: &str) -> String {
    let (playback, info) = match Playback::start(device_name) {
        Ok(opened) => opened,
        Err(error) => return format!("FAILED to open: {error}\n"),
    };
    let mut tone = Vec::new();
    let seconds = 0.7;
    let samples = (OUTPUT_SAMPLE_RATE as f32 * seconds) as usize;
    for index in 0..samples {
        let t = index as f32 / OUTPUT_SAMPLE_RATE as f32;
        // 440 Hz at a quarter volume: audible, not startling.
        let value = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.25;
        tone.push(value);
    }
    playback.push_pcm16(&f32_to_pcm16(&tone));
    std::thread::sleep(Duration::from_millis(900));
    let left = playback.queued_millis();
    format!(
        "device             {}\nrate               {} Hz\nchannels           {}\nformat             {}\nplayed             {} ms of 440 Hz\nstill queued       {} ms\nverdict            {}\n",
        info.device,
        info.sample_rate,
        info.channels,
        info.format,
        (seconds * 1000.0) as u32,
        left,
        if left == 0 {
            "OK - the tone was consumed by the device"
        } else {
            "STUCK - the device is not consuming queued audio"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_described_without_printing_it() {
        let mut config = Config::default();
        config.voice.api_key = "AQ.abcdefgh1234".to_string();
        let summary = settings_summary(&config);
        assert!(summary.contains("present"));
        assert!(!summary.contains("AQ.abcdefgh1234"), "the key must not be printed");
        assert!(summary.contains("1234"), "the tail is enough to tell two keys apart");
    }

    #[test]
    fn a_missing_key_is_called_out() {
        let mut config = Config::default();
        config.voice.api_key.clear();
        // SAFETY: this test owns the variable for its duration.
        unsafe { std::env::remove_var("NEX_VOICE_API_KEY") };
        assert!(settings_summary(&config).contains("MISSING"));
    }
}
