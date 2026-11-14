//! Text cut to a size, always on a character boundary.

/// The first `max` characters of `text`.
#[must_use]
pub fn prefix(text: &str, max: usize) -> &str {
  match text.char_indices().nth(max) {
    Some((at, _)) => &text[..at],
    None => text,
  }
}

/// As much of `text` as fits in `max` bytes.
#[must_use]
pub fn prefix_bytes(text: &str, max: usize) -> &str {
  if text.len() <= max {
    return text;
  }
  let mut end = max;
  while !text.is_char_boundary(end) {
    end -= 1;
  }
  &text[..end]
}

/// The last `count` characters of `text`.
#[must_use]
pub fn suffix(text: &str, count: usize) -> &str {
  let skip = text.chars().count().saturating_sub(count);
  match text.char_indices().nth(skip) {
    Some((at, _)) => &text[at..],
    None => "",
  }
}

/// `text` cut to `max` characters, marked where it was cut.
#[must_use]
pub fn clip(text: &str, max: usize) -> String {
  let kept = prefix(text, max);
  if kept.len() == text.len() {
    text.to_owned()
  } else {
    format!("{kept}…")
  }
}

/// `text` cut to `max` bytes, marked where it was cut.
#[must_use]
pub fn clip_bytes(text: &str, max: usize) -> String {
  let kept = prefix_bytes(text, max);
  if kept.len() == text.len() {
    text.to_owned()
  } else {
    format!("{kept}…")
  }
}

/// `text` in at most `max` characters, the last of them an ellipsis where
/// it was cut.
#[must_use]
pub fn fit(text: &str, max: usize) -> String {
  if text.chars().count() <= max {
    text.to_owned()
  } else {
    clip(text, max.saturating_sub(1))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn cuts_fall_between_characters() {
    let text = "café 東京";
    assert_eq!(prefix(text, 4), "café");
    assert_eq!(prefix(text, 40), text);
    assert_eq!(prefix_bytes(text, 4), "caf");
    assert_eq!(prefix_bytes(text, 8), "café ");
    assert_eq!(prefix_bytes("héllo", 2), "h");
    assert_eq!(prefix_bytes("hi", 10), "hi");
    assert_eq!(suffix(text, 2), "東京");
    assert_eq!(suffix("ab", 4), "ab");
    assert_eq!(suffix("", 4), "");
    assert_eq!(clip(text, 4), "café…");
    assert_eq!(clip(text, 7), text);
    assert_eq!(clip_bytes(text, 7), "café …");
    assert_eq!(fit(text, 7), text);
    assert_eq!(fit(text, 6), "café …");
    assert_eq!(fit(text, 6).chars().count(), 6);
  }
}
