//! Deterministic RLHF comment parser ported from
//! `apps/api-go/cmd/api/routing_feedback.go`.
//!
//! Step 5 scope: parse the *comment* into a sentiment + quality signal that we
//! store in `feedback.rlhf_score`. The composite reward
//! (`0.60·rlhf + 0.20·(1-latency) + 0.20·(1-cost)`) is computed in Step 6's
//! `score-rewards` and is intentionally NOT implemented here.
//!
//! No LLM / external API calls. Keyword tables are mirrored byte-for-byte from
//! the Go source so the two paths stay in sync.

/// Positive keyword table — mirrors `rlhfPositiveKeywords` in
/// `apps/api-go/cmd/api/routing_feedback.go` (around line 98).
pub const POSITIVE_KEYWORDS: &[&str] = &[
    "great",
    "good",
    "excellent",
    "perfect",
    "accurate",
    "clear",
    "smooth",
    "amazing",
    "love",
    "liked",
    "impressive",
    "beautiful",
    "realistic",
    "natural",
    "crisp",
    "sharp",
    "fluent",
    "responsive",
    "fast",
    "quick",
];

/// Negative keyword table — mirrors `rlhfNegativeKeywords` in the Go source
/// (around line 104).
pub const NEGATIVE_KEYWORDS: &[&str] = &[
    "bad",
    "poor",
    "wrong",
    "blurry",
    "slow",
    "error",
    "failed",
    "incorrect",
    "terrible",
    "inaccurate",
    "ugly",
    "glitch",
    "stuttering",
    "frozen",
    "weird",
    "distorted",
    "artifacts",
    "broken",
    "awful",
    "horrible",
];

/// Output of the deterministic comment parser. Mirrors the subset of
/// `parsedRLHFFeatures` that Step 5 stores; topics/issue flags are deferred.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedComment {
    pub sentiment: Sentiment,
    /// Quality signal in `[0.0, 1.0]`. This becomes `feedback.rlhf_score`.
    pub quality_signal: f64,
    pub positive_hits: Vec<&'static str>,
    pub negative_hits: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sentiment {
    Positive,
    Negative,
    Mixed,
    Neutral,
}

impl Sentiment {
    pub fn as_str(self) -> &'static str {
        match self {
            Sentiment::Positive => "positive",
            Sentiment::Negative => "negative",
            Sentiment::Mixed => "mixed",
            Sentiment::Neutral => "neutral",
        }
    }
}

/// Lower-cases the comment, scans the positive and negative keyword tables in
/// declaration order, and derives a sentiment + quality signal.
///
/// Iteration order matches the Go source so the two implementations agree on
/// the keyword lists they emit.
pub fn parse_comment(comment: &str) -> ParsedComment {
    let text = comment.to_lowercase();

    let mut positive_hits: Vec<&'static str> = Vec::new();
    for &kw in POSITIVE_KEYWORDS {
        if text.contains(kw) {
            positive_hits.push(kw);
        }
    }
    let mut negative_hits: Vec<&'static str> = Vec::new();
    for &kw in NEGATIVE_KEYWORDS {
        if text.contains(kw) {
            negative_hits.push(kw);
        }
    }

    let pos_count = positive_hits.len() as f64;
    let neg_count = negative_hits.len() as f64;

    let sentiment = match (pos_count > 0.0, neg_count > 0.0) {
        (true, true) => Sentiment::Mixed,
        (true, false) => Sentiment::Positive,
        (false, true) => Sentiment::Negative,
        (false, false) => Sentiment::Neutral,
    };

    // Quality-signal formula — verbatim port of routing_feedback.go:263–270.
    let quality_signal = match sentiment {
        Sentiment::Positive => (0.65 + pos_count * 0.05).min(1.0),
        Sentiment::Negative => (0.35 - neg_count * 0.05).max(0.0),
        Sentiment::Mixed => clamp(0.50 + (pos_count - neg_count) * 0.05, 0.0, 1.0),
        Sentiment::Neutral => 0.50,
    };

    ParsedComment {
        sentiment,
        quality_signal,
        positive_hits,
        negative_hits,
    }
}

/// Project the parsed comment to the `rlhf_score` primitive stored in the
/// `feedback` table. This is just the `quality_signal` field today; the field
/// is broken out so Step 6's composite-reward formula has a stable handle.
pub fn rlhf_score_from(parsed: &ParsedComment) -> f64 {
    parsed.quality_signal
}

fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Allow up to 1e-3 drift to match the Go test tolerance.
    fn approx_eq(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    // 1. Empty string → neutral, 0.50.
    #[test]
    fn empty_comment_is_neutral() {
        let p = parse_comment("");
        assert_eq!(p.sentiment, Sentiment::Neutral);
        assert!(approx_eq(p.quality_signal, 0.50));
        assert!(p.positive_hits.is_empty());
        assert!(p.negative_hits.is_empty());
    }

    // 2. Pure positive — should land above 0.65.
    #[test]
    fn pure_positive_sentiment() {
        let p = parse_comment("The output was great and really accurate!");
        assert_eq!(p.sentiment, Sentiment::Positive);
        assert!(p.quality_signal > 0.65, "got {}", p.quality_signal);
        assert!(p.negative_hits.is_empty());
        assert!(!p.positive_hits.is_empty());
    }

    // 3. Pure negative — should land below 0.35.
    #[test]
    fn pure_negative_sentiment() {
        let p = parse_comment("This is terrible and the output was blurry and wrong.");
        assert_eq!(p.sentiment, Sentiment::Negative);
        assert!(p.quality_signal < 0.35, "got {}", p.quality_signal);
        assert!(!p.negative_hits.is_empty());
    }

    // 4. Mixed sentiment — both positive and negative hits present.
    #[test]
    fn mixed_sentiment() {
        let p = parse_comment("Quality is great but it was slow and blurry in places.");
        assert_eq!(p.sentiment, Sentiment::Mixed);
        assert!(approx_eq(p.quality_signal, 0.45));
    }

    // 5. Neutral / garbled non-English string — no keyword hits.
    #[test]
    fn garbled_non_english_is_neutral() {
        let p = parse_comment("乱码内容 zażółć gęślą jaźń");
        assert_eq!(p.sentiment, Sentiment::Neutral);
        assert!(approx_eq(p.quality_signal, 0.50));
    }

    // 6. Latency-related (negative on "slow").
    #[test]
    fn latency_complaint_is_negative() {
        let p = parse_comment("it was very slow to generate");
        assert_eq!(p.sentiment, Sentiment::Negative);
        assert!(p.negative_hits.contains(&"slow"));
    }

    // 7. Cost-related → no direct sentiment keyword; "cost" is not in
    // POSITIVE/NEGATIVE so the comment alone is neutral (issue flags would
    // catch the cost angle in the Go path; not in Step 5 scope).
    #[test]
    fn cost_only_phrase_is_neutral() {
        let p = parse_comment("the cost was high");
        assert_eq!(p.sentiment, Sentiment::Neutral);
        assert!(approx_eq(p.quality_signal, 0.50));
    }

    // 8. Single positive word.
    #[test]
    fn single_positive_word() {
        let p = parse_comment("good");
        assert_eq!(p.sentiment, Sentiment::Positive);
        assert!(approx_eq(p.quality_signal, 0.70));
    }

    // 9. Single negative word.
    #[test]
    fn single_negative_word() {
        let p = parse_comment("awful");
        assert_eq!(p.sentiment, Sentiment::Negative);
        assert!(approx_eq(p.quality_signal, 0.30));
    }

    // 10. Pile-on positive — quality_signal clamped to 1.0.
    #[test]
    fn quality_signal_clamped_to_one() {
        let p = parse_comment(
            "great good excellent perfect accurate clear smooth amazing impressive beautiful",
        );
        assert!(p.quality_signal <= 1.0);
        assert!(approx_eq(p.quality_signal, 1.0));
    }

    // 11. Pile-on negative — quality_signal clamped to 0.0.
    #[test]
    fn quality_signal_clamped_to_zero() {
        let p = parse_comment(
            "terrible awful horrible broken blurry wrong failed artifacts distorted frozen weird",
        );
        assert!(p.quality_signal >= 0.0);
        assert!(approx_eq(p.quality_signal, 0.0));
    }

    // 12. rlhf_score_from is just the quality_signal pass-through.
    #[test]
    fn rlhf_score_matches_quality_signal() {
        let p = parse_comment("loved it, perfect match for the brand");
        let score = rlhf_score_from(&p);
        assert!(approx_eq(score, p.quality_signal));
        assert!(score > 0.65);
    }

    // 13. Iteration order: positive_hits comes out in keyword-table order.
    #[test]
    fn positive_hits_in_table_order() {
        let p = parse_comment("amazing and great");
        // POSITIVE_KEYWORDS order: "great" (index 0) appears before "amazing" (index 7).
        assert_eq!(p.positive_hits, vec!["great", "amazing"]);
    }
}
