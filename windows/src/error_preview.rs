//! Wrap a diagnostic using the caller's font measurements in UTF-16 code units.

pub fn lines(
    message: &str,
    width: i32,
    ellipsis_width: i32,
    mut fit: impl FnMut(&[u16], i32) -> usize,
) -> Vec<Vec<u16>> {
    let message = message.replace("\r\n", "\n").replace('\r', "\n");
    let mut paragraphs = message.split('\n').peekable();
    let mut preview = Vec::with_capacity(3);
    while let Some(paragraph) = paragraphs.next() {
        let paragraph: Vec<u16> = paragraph.encode_utf16().collect();
        let mut rest = paragraph.as_slice();
        loop {
            let end = fitted(&mut fit, rest, width);
            let wraps = rest[end..].iter().any(|&unit| !is_space(unit));
            if preview.len() == 2 && (wraps || paragraphs.peek().is_some()) {
                let end = fitted(&mut fit, rest, width - ellipsis_width).min(end);
                let mut last = trim_end(&rest[..end]).to_vec();
                last.extend([b'.' as u16; 3]);
                preview.push(last);
                return preview;
            }
            let end = if wraps && !is_space(rest[end]) {
                rest[..end]
                    .iter()
                    .rposition(|&unit| is_space(unit))
                    .filter(|&position| position > 0)
                    .unwrap_or_else(|| {
                        // Even if measuring fails, consume at least one Unicode scalar.
                        end.max(if rest[0] >= 0xD800 && rest[0] <= 0xDBFF {
                            2
                        } else {
                            1
                        })
                    })
            } else {
                end
            };
            preview.push(trim_end(&rest[..end]).to_vec());
            if !wraps {
                break;
            }
            rest = &rest[end..];
            rest = &rest[rest
                .iter()
                .position(|&unit| !is_space(unit))
                .unwrap_or(rest.len())..];
            if rest.is_empty() {
                break;
            }
        }
    }
    preview
}

fn fitted(fit: &mut impl FnMut(&[u16], i32) -> usize, text: &[u16], width: i32) -> usize {
    let end = fit(text, width).min(text.len());
    // GDI reports UTF-16 code units, which can put the boundary inside a surrogate pair.
    if end > 0 && (0xD800..=0xDBFF).contains(&text[end - 1]) {
        end - 1
    } else {
        end
    }
}

fn is_space(unit: u16) -> bool {
    char::from_u32(unit.into()).is_some_and(char::is_whitespace)
}

fn trim_end(text: &[u16]) -> &[u16] {
    &text[..text
        .iter()
        .rposition(|&unit| !is_space(unit))
        .map_or(0, |i| i + 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(text: &str, width: i32) -> Vec<String> {
        lines(text, width, 3, |text, width| {
            text.len().min(width.max(0) as usize)
        })
        .iter()
        .map(|line| String::from_utf16(line).unwrap())
        .collect()
    }

    #[test]
    fn wraps_words_and_keeps_exactly_three_lines_without_ellipsis() {
        assert_eq!(preview("Port busy", 20), ["Port busy"]);
        assert_eq!(preview("one two three", 5), ["one", "two", "three"]);
        assert_eq!(
            preview("one two three four", 7),
            ["one two", "three", "four"]
        );
        assert_eq!(
            preview("one\ntwo\nthree          ", 5),
            ["one", "two", "three"]
        );
    }

    #[test]
    fn truncates_explicit_newlines_and_unbroken_text() {
        assert_eq!(
            preview("one\r\ntwo\rthree\nfour", 8),
            ["one", "two", "three..."]
        );
        assert_eq!(preview("ABCDEFGHIJKLMNO", 5), ["ABCDE", "FGHIJ", "KLMNO"]);
        assert_eq!(preview("ABCDEFGHIJKLMNOP", 5), ["ABCDE", "FGHIJ", "KL..."]);
        assert_eq!(
            preview("这是一条很长的测试错误", 4),
            ["这是一条", "很长的测", "试错误"]
        );
    }

    #[test]
    fn keeps_utf16_pairs_intact() {
        assert_eq!(preview("😀😀😀😀", 3), ["😀", "😀", "..."]);
    }
}
