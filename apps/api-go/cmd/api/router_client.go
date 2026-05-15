package main

import (
	"encoding/json"
	"sync"
	"time"
)

// ── Adaptive-routing response types ───────────────────────────────────────────
//
// These mirror the Rust AdaptiveRouteInfo block that the router appends to
// every /route response when adaptive routing is enabled.  All structs use
// the exact JSON key names produced by the Rust serde serialiser.

// adaptiveRouting is the top-level "adaptive" object in a /route response.
//
// Seven scalar fields (PolicyType … RewardPrior) are promoted from
// BanditMetadata for convenient access; they carry json:"-" so they do not
// appear in marshalled output (they are derived on decode only).
type adaptiveRouting struct {
	// Scalars promoted from BanditMetadata after JSON decoding.
	PolicyType       string  `json:"-"`
	PredictedReward  float64 `json:"-"`
	Uncertainty      float64 `json:"-"`
	FinalBanditScore float64 `json:"-"`
	DriftScore       float64 `json:"-"`
	Exploration      bool    `json:"-"`
	RewardPrior      float64 `json:"-"` // = selection.exploration_rate

	// Typed sub-objects that map directly to the Rust JSON structure.
	OperatorExplanation *operatorExplanation `json:"operator_explanation,omitempty"`
	CandidateScores     []candidateScore     `json:"candidates,omitempty"`
	RewardPrediction    *rewardPrediction    `json:"reward_prediction,omitempty"`
	BanditMetadata      *banditMetadata      `json:"selection,omitempty"`
	DriftMetrics        *driftMetrics        `json:"drift,omitempty"`
}

// UnmarshalJSON decodes the adaptive block and then promotes key scalars from
// BanditMetadata so callers can access them without traversing the sub-struct.
func (a *adaptiveRouting) UnmarshalJSON(data []byte) error {
	type plain adaptiveRouting
	if err := json.Unmarshal(data, (*plain)(a)); err != nil {
		return err
	}
	if bm := a.BanditMetadata; bm != nil {
		a.PolicyType       = bm.PolicyName
		a.PredictedReward  = bm.PredictedReward
		a.Uncertainty      = bm.Uncertainty
		a.FinalBanditScore = bm.FinalBanditScore
		a.DriftScore       = bm.DriftScore
		a.Exploration      = bm.WasExploration
		a.RewardPrior      = bm.ExplorationRate
	}
	return nil
}

// banditMetadata mirrors the Rust BanditSelectionMetadata struct.
// JSON key in the response: "selection".
type banditMetadata struct {
	PolicyName       string   `json:"policy_name"`
	ExplorationRate  float64  `json:"exploration_rate"`
	WasExploration   bool     `json:"was_exploration"`
	ArmIndex         int      `json:"arm_index"`
	ArmScore         float64  `json:"arm_score"`
	ContextFeatures  []string `json:"context_features"`
	PropensityScore  float64  `json:"propensity_score"`
	SelectedActionID string   `json:"selected_action_id"`
	SelectionReason  string   `json:"selection_reason"`
	Beta             float64  `json:"beta"`
	PredictedReward  float64  `json:"predicted_reward"`
	Uncertainty      float64  `json:"uncertainty"`
	FinalBanditScore float64  `json:"final_bandit_score"`
	SampledReward    float64  `json:"sampled_reward"`
	DriftScore       float64  `json:"drift_score"`
	EffectiveEpsilon float64  `json:"effective_epsilon"`
}

// driftMetrics mirrors the Rust DriftBreakdown struct.
// JSON key in the response: "drift".
type driftMetrics struct {
	DriftScore      float64  `json:"drift_score"`
	RlhfDrift       *float64 `json:"rlhf_drift,omitempty"`
	LatencyDrift    *float64 `json:"latency_drift,omitempty"`
	ErrorDrift      *float64 `json:"error_drift,omitempty"`
	SuccessDrift    *float64 `json:"success_drift,omitempty"`
	CostDrift       *float64 `json:"cost_drift,omitempty"`
	UseCaseMixDrift float64  `json:"use_case_mix_drift"`
	ModelMixDrift   float64  `json:"model_mix_drift"`
}

// rewardPrediction mirrors the Rust RewardPrediction struct.
// JSON key in the response: "reward_prediction".
// Present only when the router emits per-request reward-prediction data.
type rewardPrediction struct {
	PredictedReward      float64            `json:"predicted_reward"`
	Confidence           float64            `json:"confidence"`
	Uncertainty          float64            `json:"uncertainty"`
	ModelID              string             `json:"model_id"`
	UseCase              *string            `json:"use_case,omitempty"`
	FeaturesUsed         []string           `json:"features_used"`
	FeatureContributions map[string]float64 `json:"feature_contributions"`
	PredictionVersion    string             `json:"prediction_version"`
}

// operatorExplanation mirrors the Rust OperatorExplanation struct.
// JSON key in the response: "operator_explanation".
type operatorExplanation struct {
	Summary               string   `json:"summary"`
	WhyThisModel          string   `json:"why_this_model"`
	WhyNotRunnerUp        *string  `json:"why_not_runner_up"`
	MainMetricsConsidered []string `json:"main_metrics_considered"`
	Tradeoffs             []string `json:"tradeoffs"`
	Risks                 []string `json:"risks"`
	RecommendedMonitoring []string `json:"recommended_monitoring"`
	Confidence            string   `json:"confidence"`
}

// candidateScore mirrors the Rust AdaptiveCandidate struct.
// JSON key in the response: items within "candidates".
type candidateScore struct {
	ActionID           string   `json:"action_id"`
	ActionType         string   `json:"action_type"`
	Provider           string   `json:"provider"`
	ModelID            string   `json:"model_id"`
	ModelName          string   `json:"model_name"`
	RouteClass         string   `json:"route_class"`
	BaseRouterScore    float64  `json:"base_router_score"`
	QualityScore       float64  `json:"quality_score"`
	CostEstimate       int      `json:"cost_estimate"`
	LatencyEstimateMS  int      `json:"latency_estimate_ms"`
	ReliabilityScore   float64  `json:"reliability_score"`
	UseCaseMatchScore  float64  `json:"use_case_match_score"`
	CapabilityMatch    bool     `json:"capability_match"`
	RiskNotes          []string `json:"risk_notes"`
	PredictedReward    float64  `json:"predicted_reward"`
	Uncertainty        float64  `json:"uncertainty"`
}

// routerBreaker is a small sliding-window circuit breaker for the api-go ->
// router-rust HTTP call. Failures (transport errors and 5xx) are recorded;
// when the failure rate over `window` exceeds `threshold` (with at least
// `minTotal` samples), the breaker opens for `cooldown` and rejects calls
// fast with 503. After cooldown elapses one probe is allowed; if it
// succeeds the breaker closes, otherwise it re-opens for another cooldown.
//
// 4xx responses are caller errors and should not feed this breaker.
type routerBreaker struct {
	mu        sync.Mutex
	samples   []breakerSample
	window    time.Duration
	cooldown  time.Duration
	minTotal  int
	threshold float64
	openUntil time.Time
	now       func() time.Time
}

type breakerSample struct {
	at      time.Time
	failure bool
}

type routerBreakerSettings struct {
	Window    time.Duration
	Cooldown  time.Duration
	MinTotal  int
	Threshold float64
	Now       func() time.Time
}

func newRouterBreaker(s routerBreakerSettings) *routerBreaker {
	if s.Window <= 0 {
		s.Window = 60 * time.Second
	}
	if s.Cooldown <= 0 {
		s.Cooldown = 30 * time.Second
	}
	if s.MinTotal <= 0 {
		s.MinTotal = 5
	}
	if s.Threshold <= 0 {
		s.Threshold = 0.5
	}
	if s.Now == nil {
		s.Now = time.Now
	}
	return &routerBreaker{
		window:    s.Window,
		cooldown:  s.Cooldown,
		minTotal:  s.MinTotal,
		threshold: s.Threshold,
		now:       s.Now,
	}
}

// allow returns true when a request may be sent to the router. When the
// breaker is open and still inside the cooldown window, returns false.
// After cooldown elapses, returns true (allowing one probe) without
// resetting state — the result of that probe is reported via record.
func (rb *routerBreaker) allow() bool {
	rb.mu.Lock()
	defer rb.mu.Unlock()
	if rb.openUntil.IsZero() {
		return true
	}
	return !rb.now().Before(rb.openUntil)
}

// record adds the result of a router call to the sample window and
// re-evaluates the breaker state. success=false means transport error
// or 5xx; 4xx errors should not be recorded here (they're caller errors,
// not router-health signals).
func (rb *routerBreaker) record(success bool) {
	rb.mu.Lock()
	defer rb.mu.Unlock()

	now := rb.now()
	cutoff := now.Add(-rb.window)
	kept := rb.samples[:0]
	for _, s := range rb.samples {
		if s.at.After(cutoff) {
			kept = append(kept, s)
		}
	}
	rb.samples = append(kept, breakerSample{at: now, failure: !success})

	// Half-open: probe just completed.
	if !rb.openUntil.IsZero() && !now.Before(rb.openUntil) {
		if success {
			rb.openUntil = time.Time{}
			rb.samples = rb.samples[:0]
		} else {
			rb.openUntil = now.Add(rb.cooldown)
		}
		return
	}

	if !rb.openUntil.IsZero() {
		// Still cooling off; nothing to evaluate.
		return
	}

	total := len(rb.samples)
	if total < rb.minTotal {
		return
	}
	failures := 0
	for _, s := range rb.samples {
		if s.failure {
			failures++
		}
	}
	if float64(failures)/float64(total) > rb.threshold {
		rb.openUntil = now.Add(rb.cooldown)
	}
}

// routerRetryBackoff returns the delay to apply before the Nth retry
// attempt (1-indexed). 100ms, 400ms, then capped at 1.6s for any
// further attempts (we currently only call up to attempt=2).
func routerRetryBackoff(attempt int) time.Duration {
	if attempt <= 0 {
		return 0
	}
	base := 100 * time.Millisecond
	d := base
	for i := 1; i < attempt; i++ {
		d *= 4
	}
	max := 1600 * time.Millisecond
	if d > max {
		return max
	}
	return d
}

const maxRouterRetries = 2
