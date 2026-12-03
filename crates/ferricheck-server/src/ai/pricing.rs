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

/// Strips an optional Bedrock geographic routing prefix (`us.`, `eu.`, `ap.`,
/// `apac.`, `global.`) and vendor prefix (`anthropic.`, `amazon.`, `meta.`,
/// `deepseek.`, `mistral.`, `qwen.`), returning `(vendor, remainder)`.
fn strip_bedrock_prefix(model: &str) -> (Option<&'static str>, &str) {
  let without_geo = ["us.", "eu.", "ap.", "apac.", "global."]
    .iter()
    .find_map(|geo| model.strip_prefix(geo))
    .unwrap_or(model);
  for vendor in ["anthropic", "amazon", "meta", "deepseek", "mistral", "qwen"] {
    if let Some(rest) = without_geo.strip_prefix(vendor).and_then(|s| s.strip_prefix('.')) {
      return (Some(vendor), rest);
    }
  }
  (None, model)
}

/// Strips trailing Bedrock version suffixes such as `-v1:0`, `-v2:0`, `-v1`, or `:0`.
fn strip_bedrock_version(model: &str) -> &str {
  let without_colon = match model.rsplit_once(':') {
    Some((prefix, rev)) if !rev.is_empty() && rev.bytes().all(|b| b.is_ascii_digit()) => prefix,
    _ => model,
  };
  match without_colon.rsplit_once("-v") {
    Some((prefix, ver)) if !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit()) => prefix,
    _ => without_colon,
  }
}

fn claude_price(stem: &str) -> Option<Price> {
  if matches_family(stem, "claude-sonnet-5-5") {
    Some(per_mtok(200, 1000, 100))
  } else if matches_family(stem, "claude-sonnet-5") {
    Some(per_mtok(200, 1000, 200))
  } else if matches_family(stem, "claude-sonnet-4-6")
    || matches_family(stem, "claude-sonnet-4-5")
    || matches_family(stem, "claude-sonnet-4")
    || matches_family(stem, "claude-3-7-sonnet")
    || matches_family(stem, "claude-3-5-sonnet")
  {
    Some(per_mtok(300, 1500, 300))
  } else if matches_family(stem, "claude-opus-5-5") {
    Some(per_mtok(400, 2000, 200))
  } else if matches_family(stem, "claude-opus-5")
    || matches_family(stem, "claude-opus-4-8")
    || matches_family(stem, "claude-opus-4-7")
    || matches_family(stem, "claude-opus-4-6")
    || matches_family(stem, "claude-opus-4-5")
  {
    Some(per_mtok(500, 2500, 500))
  } else if matches_family(stem, "claude-opus-4-1") || matches_family(stem, "claude-opus-4") {
    Some(per_mtok(1500, 7500, 1500))
  } else if matches_family(stem, "claude-haiku-5-5") {
    Some(per_mtok(10, 50, 10))
  } else if matches_family(stem, "claude-haiku-4-5") {
    Some(per_mtok(100, 500, 100))
  } else if matches_family(stem, "claude-3-5-haiku") {
    Some(per_mtok(80, 400, 80))
  } else if matches_family(stem, "claude-3-haiku") {
    Some(per_mtok(25, 125, 25))
  } else if matches_family(stem, "claude-fable-5-2") {
    Some(per_mtok(800, 4000, 200))
  } else {
    None
  }
}

fn bedrock_vendor_price(vendor: &str, stem: &str) -> Option<Price> {
  match vendor {
    "anthropic" => claude_price(stem),
    "amazon" => {
      if matches_family(stem, "nova-premier") {
        Some(per_mtok(250, 1250, 625))
      } else if matches_family(stem, "nova-pro") {
        Some(per_mtok(80, 320, 200))
      } else if matches_family(stem, "nova-lite") {
        Some(per_mtok(6, 24, 15))
      } else if matches_family(stem, "nova-micro") {
        // $0.035 input / $0.14 output per million tokens.
        Some(Price {
          input: 35,
          output: 140,
          cache_write: 44,
          cache_read: 9,
        })
      } else {
        None
      }
    },
    "meta" => {
      if stem.contains("405b") {
        Some(per_mtok(240, 240, 240))
      } else if stem.contains("70b") || stem.contains("90b") || stem.contains("maverick") {
        Some(per_mtok(72, 72, 72))
      } else {
        Some(per_mtok(22, 22, 22))
      }
    },
    "deepseek" => Some(per_mtok(135, 540, 135)),
    "mistral" => {
      if stem.contains("large") {
        Some(per_mtok(200, 600, 200))
      } else {
        Some(per_mtok(45, 70, 45))
      }
    },
    "qwen" => Some(per_mtok(50, 150, 50)),
    _ => None,
  }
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
  // Strip optional router/ARN path prefix such as `openai/gpt-4o-mini`,
  // `meta-llama/llama-3.3`, or `arn:aws:bedrock:...:inference-profile/us.anthropic...`.
  let base = normalized.rsplit('/').next().unwrap_or(normalized.as_str());

  // Amazon Bedrock model IDs (`us.anthropic.claude-sonnet-4-5-20250929-v1:0`,
  // `amazon.nova-pro-v1:0`, `us.meta.llama3-3-70b-instruct-v1:0`, etc.).
  let (bedrock_vendor, stripped) = strip_bedrock_prefix(base);
  if let Some(vendor) = bedrock_vendor {
    let stem = strip_bedrock_version(stripped);
    if let Some(bedrock_price) = bedrock_vendor_price(vendor, stem) {
      return bedrock_price;
    }
  }

  // Direct/router Claude dated snapshots (e.g. `anthropic/claude-sonnet-4-5-20250929`).
  if let Some(anthropic_price) = claude_price(base) {
    return anthropic_price;
  }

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

  #[test]
  fn normalizes_bedrock_model_ids_to_accurate_on_demand_pricing() {
    // Bedrock Anthropic Claude families (US, EU, AP, Global, inference profile ARN)
    assert_eq!(
      price("us.anthropic.claude-sonnet-4-5-20250929-v1:0"),
      price("claude-sonnet-4-6")
    );
    assert_eq!(price("global.anthropic.claude-sonnet-4-6"), price("claude-sonnet-4-6"));
    assert_eq!(
      price("eu.anthropic.claude-sonnet-4-5-20250929-v1:0"),
      price("claude-sonnet-4-6")
    );
    assert_eq!(
      price("us.anthropic.claude-haiku-4-5-20251001-v1:0"),
      price("claude-haiku-4-5")
    );
    assert_eq!(
      price("global.anthropic.claude-haiku-4-5-20251001-v1:0"),
      price("claude-haiku-4-5")
    );
    assert_eq!(price("us.anthropic.claude-opus-4-6-v1"), price("claude-opus-4-6"));
    assert_eq!(
      price("arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.anthropic.claude-sonnet-4-5-20250929-v1:0"),
      price("claude-sonnet-4-6")
    );

    // Amazon Nova family
    let nova_pro = price("amazon.nova-pro-v1:0");
    assert_eq!(nova_pro.input, 800);
    assert_eq!(nova_pro.output, 3200);
    assert_eq!(price("us.amazon.nova-pro-v1:0"), nova_pro);

    let nova_lite = price("amazon.nova-lite-v1:0");
    assert_eq!(nova_lite.input, 60);
    assert_eq!(nova_lite.output, 240);

    let nova_micro = price("amazon.nova-micro-v1:0");
    assert_eq!(nova_micro.input, 35);
    assert_eq!(nova_micro.output, 140);

    // Bedrock hosted Meta Llama and DeepSeek use reasonable on-demand rates (not ZERO, not DEAREST).
    for hosted in [
      "us.meta.llama3-3-70b-instruct-v1:0",
      "meta.llama3-1-8b-instruct-v1:0",
      "us.deepseek.r1-v1:0",
      "mistral.mistral-large-2407-v1:0",
    ] {
      let p = price(hosted);
      assert_ne!(p, ZERO, "Bedrock hosted {hosted} should not be ZERO");
      assert_ne!(p, DEAREST, "Bedrock hosted {hosted} should not fall back to DEAREST");
    }
  }
}
