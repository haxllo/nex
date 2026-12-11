//! The anonymous ownership pipe only carries release and renew. EOF, an
//! incomplete/invalid stream, or losing the receiver all end ownership.
use std::io::Read;

pub(super) fn read_commands(mut input: impl Read, mut deliver: impl FnMut(bool) -> bool) {
    let mut byte = [0_u8; 1];
    while input.read_exact(&mut byte).is_ok() {
        let enabled = match byte[0] {
            0 => false,
            1 => true,
            _ => break,
        };
        if !deliver(enabled) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    #[test]
    fn eof_or_invalid_data_drops_the_lease_channel_without_an_extra_renewal() {
        for bytes in [vec![1, 1, 0, 1], vec![1, 1, 0, 1, 255, 1, 1]] {
            let (tx, rx) = channel();
            read_commands(bytes.as_slice(), move |on| tx.send(on).is_ok());
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), [true, true, false, true]);
            assert!(rx.recv().is_err());
        }
    }
}
