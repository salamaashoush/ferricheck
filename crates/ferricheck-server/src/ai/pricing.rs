//! What a call costs at Anthropic's list prices, for the usage page and the
//! plan's monthly allowance.

use super::messages::Tokens;

/// Billionths of a dollar per token, which is dollars per billion tokens:
/// $2 per million tokens is 2000. Cache writes are the five-minute kind,
/// 1.25 times the input price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
  pub input: u64,
  pub output: u64,
  pub cache_write: u64,
  pub cache_read: u64,
}

const fn per_mtok(input_cents: u64, output_cents: u64, cache_read_tenths_of_cents: u64) -> Price {
  Price {
    input: input_cents * 10,
    output: output_cents * 10,
    cache_write: input_cents * 10 * 5 / 4,
    cache_read: cache_read_tenths_of_cents,
  }
}

/// A model missing here is priced as the dearest one listed, so an
/// allowance runs out early rather than late.
const DEAREST: Price = per_mtok(1000, 5000, 250);

#[must_use]
pub const fn price(model: &str) -> Price {
  match model.as_bytes() {
    b"claude-sonnet-5-5" => per_mtok(200, 1000, 100),
    b"claude-sonnet-5" => per_mtok(200, 1000, 200),
    b"claude-sonnet-4-6" => per_mtok(300, 1500, 300),
    b"claude-opus-5-5" => per_mtok(400, 2000, 200),
    b"claude-opus-5" | b"claude-opus-4-8" | b"claude-opus-4-7" | b"claude-opus-4-6" => per_mtok(500, 2500, 500),
    b"claude-haiku-5-5" => per_mtok(10, 50, 10),
    b"claude-haiku-4-5" => per_mtok(100, 500, 100),
    b"claude-fable-5-2" => per_mtok(800, 4000, 200),
    b"gpt-4o-mini" => per_mtok(15, 60, 75),
    b"gpt-4o" => per_mtok(250, 1000, 1250),
    b"gpt-4.1-mini" => per_mtok(40, 160, 100),
    b"gpt-4.1-nano" => per_mtok(10, 40, 25),
    b"gpt-4.1" => per_mtok(200, 800, 500),
    b"o3-mini" | b"o4-mini" => per_mtok(110, 440, 275),
    _ => DEAREST,
  }
}

impl Price {
  /// Millionths of a dollar, rounded up.
  #[must_use]
  pub fn micros(&self, tokens: &Tokens) -> i64 {
    let nanos = tokens.input * self.input
      + tokens.output * self.output
      + tokens.cache_write * self.cache_write
      + tokens.cache_read * self.cache_read;
    i64::try_from(nanos.div_ceil(1000)).unwrap_or(i64::MAX)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn costs_follow_the_list_prices() {
    let tokens = Tokens {
      input: 1_000,
      output: 2_000,
      cache_write: 4_000,
      cache_read: 10_000,
    };
    // $2, $10, $2.50 and $0.10 per million tokens.
    assert_eq!(
      price("claude-sonnet-5-5").micros(&tokens),
      2_000 + 20_000 + 10_000 + 1_000
    );
    assert_eq!(price("claude-sonnet-5-5").micros(&Tokens::default()), 0);
    assert_eq!(
      price("claude-sonnet-5-5").micros(&Tokens {
        cache_read: 1,
        ..Tokens::default()
      }),
      1,
      "rounded up"
    );
    assert_eq!(price("some-new-model"), DEAREST);
  }
}
