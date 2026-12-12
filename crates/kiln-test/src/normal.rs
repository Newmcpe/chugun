/// Removes the time field of a libtest summary line, the only part of the output that
/// differs between two runs of an equal test.
#[must_use]
pub fn normalize(output: &[u8]) -> Vec<u8> {
    const MARK: &[u8] = b"; finished in ";
    let mut out = Vec::with_capacity(output.len());
    for line in output.split_inclusive(|b| *b == b'\n') {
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

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn the_time_of_a_summary_line_goes_and_other_lines_stay() {
        let fast = b"running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let slow = b"running 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.52s\n";
        assert_eq!(normalize(fast), normalize(slow));
        assert!(String::from_utf8(normalize(fast)).unwrap().contains("0 filtered out\n"));
        assert_ne!(normalize(b"test b ... FAILED\n"), normalize(b"test b ... ok\n"));
        let text = b"a line says finished in 3s\n";
        assert_eq!(normalize(text), text);
    }
}
