/// Removes the time field of a libtest summary line and the thread id of a panic line. Both
/// differ between two runs of an equal test.
#[must_use]
pub(crate) fn normalize(output: &[u8]) -> Vec<u8> {
    const MARK: &[u8] = b"; finished in ";
    let mut out = Vec::with_capacity(output.len());
    for raw in output.split_inclusive(|b| *b == b'\n') {
        let line = &strip_thread_id(raw);
        let summary = line.starts_with(b"test result: ");
        let cut = summary
            .then(|| line.windows(MARK.len()).position(|w| w == MARK))
            .flatten();
        match cut {
            Some(at) => {
                out.extend_from_slice(&line[..at]);
                if line.ends_with(b"\n") {
                    out.push(b'\n');
                }
            }
            None => out.extend_from_slice(line),
        }
    }
    out
}

fn strip_thread_id(line: &[u8]) -> Vec<u8> {
    const OPEN: &[u8] = b"' (";
    const CLOSE: &[u8] = b") panicked at ";
    if line.starts_with(b"thread '")
        && let Some(at) = line.windows(OPEN.len()).position(|w| w == OPEN)
        && let rest = &line[at + OPEN.len()..]
        && let Some(end) = rest.iter().position(|b| !b.is_ascii_digit())
        && rest[end..].starts_with(CLOSE)
    {
        return [&line[..=at], &rest[end + 1..]].concat();
    }
    line.to_vec()
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn the_time_of_a_summary_line_goes_and_other_lines_stay() {
        let fast = b"running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let slow = b"running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.52s\n";
        assert_eq!(normalize(fast), normalize(slow));
        assert!(
            String::from_utf8(normalize(fast))
                .unwrap()
                .contains("0 filtered out\n")
        );
        assert_ne!(
            normalize(b"test b ... FAILED\n"),
            normalize(b"test b ... ok\n")
        );
        let a = b"\nthread 'x' (123) panicked at src/a.rs:1:2:\nboom\n";
        let b = b"\nthread 'x' (9) panicked at src/a.rs:1:2:\nboom\n";
        assert_eq!(normalize(a), normalize(b));
        assert_ne!(
            normalize(a),
            normalize(b"\nthread 'y' (9) panicked at src/a.rs:1:2:\nboom\n")
        );
        let text = b"a line says finished in 3s\n";
        assert_eq!(normalize(text), text);
    }
}
