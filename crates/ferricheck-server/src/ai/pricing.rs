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

/// Zero price for self-hosted / local open-weight models.
pub const ZERO: Price = Price {
  input: 0,
  output: 0,
  cache_write: 0,
  cache_read: 0,
};

/// A model missing here is priced as the dearest one listed, so an
/// allowance runs out early rather than late.
const DEAREST: Price = per_mtok(1000, 5000, 250);

/// Whether `model` equals `family` or starts with `family` followed by a
/// version/snapshot delimiter (`-`, `:`, or `.`), e.g. `gpt-4o-mini-2024-07-18`.
fn matches_family(model: &str, family: &str) -> bool {
  model == family
    || model
      .strip_prefix(family)
      .is_some_and(|rest| rest.starts_with('-') || rest.starts_with(':') || rest.starts_with('.'))
}

/// Whether `model` names a common open-weight local model family (Ollama, vLLM,
/// etc.) that carries no per-token API fee.
fn is_local_open_weight(model: &str) -> bool {
  ["llama", "qwen", "mistral", "deepseek", "gemma", "phi", "codestral"]
    .iter()
    .any(|prefix| model.starts_with(prefix))
}

#[must_use]
pub fn price(model: &str) -> Price {
  match model {
    "claude-sonnet-5-5" => return per_mtok(200, 1000, 100),
    "claude-sonnet-5" => return per_mtok(200, 1000, 200),
    "claude-sonnet-4-6" => return per_mtok(300, 1500, 300),
    "claude-opus-5-5" => return per_mtok(400, 2000, 200),
    "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6" => return per_mtok(500, 2500, 500),
    "claude-haiku-5-5" => return per_mtok(10, 50, 10),
    "claude-haiku-4-5" => return per_mtok(100, 500, 100),
    "claude-fable-5-2" => return per_mtok(800, 4000, 200),
    _ => {},
  }

  let normalized = model.trim().to_ascii_lowercase();
  // Strip optional router vendor prefix such as `openai/gpt-4o-mini` or `meta-llama/llama-3.3`.
  let base = normalized.rsplit('/').next().unwrap_or(normalized.as_str());

  // OpenAI model families: check narrower prefixes before broader ones so
  // dated snapshots (e.g. `gpt-4o-mini-2024-07-18`) resolve to exact pricing.
  if matches_family(base, "gpt-4o-mini") {
    per_mtok(15, 60, 75)
  } else if matches_family(base, "gpt-4o") {
    per_mtok(250, 1000, 1250)
  } else if matches_family(base, "gpt-4.1-mini") {
    per_mtok(40, 160, 100)
  } else if matches_family(base, "gpt-4.1-nano") {
    per_mtok(10, 40, 25)
  } else if matches_family(base, "gpt-4.1") {
    per_mtok(200, 800, 500)
  } else if matches_family(base, "gpt-5-mini") {
    per_mtok(25, 200, 25)
  } else if matches_family(base, "gpt-5-nano") {
    per_mtok(5, 40, 5)
  } else if matches_family(base, "gpt-5") {
    per_mtok(125, 1000, 125)
  } else if matches_family(base, "o3-mini") || matches_family(base, "o4-mini") {
    per_mtok(110, 440, 275)
  } else if matches_family(base, "o3") {
    per_mtok(200, 800, 500)
  } else if matches_family(base, "o1-mini") {
    per_mtok(110, 440, 550)
  } else if matches_family(base, "o1") {
    per_mtok(1500, 6000, 7500)
  } else if is_local_open_weight(base) {
    ZERO
  } else {
    DEAREST
  }
}

/// Computes the cost in micro-dollars for a call. Keyless local OpenAI-compatible
/// endpoints (e.g. self-hosted Ollama without an API key) incur zero API cost.
#[must_use]
pub fn cost_micros(model: &str, tokens: &Tokens, keyless_local: bool) -> i64 {
  if keyless_local {
    return 0;
  }
  price(model).micros(tokens)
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

  #[test]
  fn matches_openai_snapshot_models_by_prefix_and_local_models_at_zero() {
    assert_eq!(price("gpt-4o-mini-2024-07-18"), price("gpt-4o-mini"));
    assert_ne!(price("gpt-4o-mini-2024-07-18"), price("gpt-4o"));
    assert_ne!(price("gpt-4o-mini-2024-07-18"), DEAREST);
    assert_eq!(price("gpt-4o-2024-08-06"), price("gpt-4o"));
    assert_eq!(price("gpt-4.1-mini-2025-04-14"), price("gpt-4.1-mini"));
    assert_eq!(price("gpt-4.1-nano-2025-04-14"), price("gpt-4.1-nano"));
    assert_eq!(price("gpt-4.1-2025-04-14"), price("gpt-4.1"));
    assert_eq!(price("gpt-5-mini-2025-08-07"), price("gpt-5-mini"));
    assert_eq!(price("gpt-5-2025-08-07"), price("gpt-5"));
    assert_eq!(price("o3-mini-2025-01-31"), price("o3-mini"));
    assert_eq!(price("o4-mini-2025-04-16"), price("o4-mini"));
    assert_eq!(price("o3-2025-04-16"), price("o3"));
    assert_eq!(price("o1-2024-12-17"), price("o1"));
    assert_eq!(price("openai/gpt-4o-mini-2024-07-18"), price("gpt-4o-mini"));

    // Local open-weight models are priced at zero.
    for local in [
      "llama3.1",
      "llama-3.3-70b-instruct",
      "qwen2.5:14b",
      "mistral-small",
      "deepseek-r1:32b",
      "gemma3:12b",
      "phi4",
      "codestral:latest",
    ] {
      assert_eq!(price(local), ZERO, "expected zero price for {local}");
    }

    // Keyless local endpoint prices even arbitrary custom model names at zero.
    let tokens = Tokens {
      input: 10_000,
      output: 2_000,
      ..Tokens::default()
    };
    assert_eq!(cost_micros("my-custom-ollama-model", &tokens, true), 0);
    assert_eq!(
      cost_micros("my-custom-ollama-model", &tokens, false),
      DEAREST.micros(&tokens)
    );
    assert_eq!(
      cost_micros("gpt-4o-mini-2024-07-18", &tokens, false),
      price("gpt-4o-mini").micros(&tokens)
    );
  }
}
