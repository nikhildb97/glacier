package main

import (
	"encoding/json"
	"errors"
	"math"
	"net/http"
	"sort"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
)

// ── Request / response types ──────────────────────────────────────────────────

type routingFeedbackRequest struct {
	RequestID        string   `json:"request_id"`
	RLHFScore        *float64 `json:"rlhf_score"`
	RLHFLabel        string   `json:"rlhf_label"`
	RLHFComment      string   `json:"rlhf_comment"`
	UserSatisfaction *float64 `json:"user_satisfaction"`
	QuerySuccess     *bool    `json:"query_success"`
	LatencyMS        *float64 `json:"latency_ms"`
	ActualCostUSD    *float64 `json:"actual_cost_usd"`
	ProviderError    bool     `json:"provider_error"`
}

// issueFlags is the structured output of the deterministic RLHF issue parser.
// Each boolean marks whether a specific failure category was detected in the
// free-text comment.  Severity summarises the overall issue load.
type issueFlags struct {
	AccuracyIssue             bool   `json:"accuracy_issue"`
	LatencyIssue              bool   `json:"latency_issue"`
	FreshnessIssue            bool   `json:"freshness_issue"`
	MotionIssue               bool   `json:"motion_issue"`
	CharacterConsistencyIssue bool   `json:"character_consistency_issue"`
	PromptFollowingIssue      bool   `json:"prompt_following_issue"`
	VisualQualityIssue        bool   `json:"visual_quality_issue"`
	ProviderIssue             bool   `json:"provider_issue"`
	CostIssue                 bool   `json:"cost_issue"`
	SafetyIssue               bool   `json:"safety_issue"`
	FormatIssue               bool   `json:"format_issue"`
	Severity                  string `json:"severity"` // "none"|"low"|"medium"|"high"
}

type parsedRLHFFeatures struct {
	Sentiment        string     `json:"sentiment"`         // "positive"|"negative"|"neutral"|"mixed"
	QualitySignal    float64    `json:"quality_signal"`    // 0.0 – 1.0
	KeywordsPositive []string   `json:"keywords_positive"`
	KeywordsNegative []string   `json:"keywords_negative"`
	Topics           []string   `json:"topics"`
	Confidence       float64    `json:"confidence"` // 0.0 – 1.0
	Issues           issueFlags `json:"issues"`
}

type computedReward struct {
	TotalReward      float64            `json:"total_reward"`
	RLHFComponent    float64            `json:"rlhf_component"`
	LatencyComponent float64            `json:"latency_component"`
	CostComponent    float64            `json:"cost_component"`
	Weights          map[string]float64 `json:"weights"`
	Breakdown        map[string]float64 `json:"breakdown"`
}

type routingFeedbackResponse struct {
	FeedbackID     string             `json:"feedback_id"`
	RequestID      string             `json:"request_id"`
	ParsedFeatures parsedRLHFFeatures `json:"parsed_features"`
	ComputedReward computedReward     `json:"computed_reward"`
}

// JSONB payload written to routing_events.rlhf.
type routingEventRLHF struct {
	RLHFScore        *float64           `json:"rlhf_score,omitempty"`
	RLHFLabel        string             `json:"rlhf_label,omitempty"`
	RLHFComment      string             `json:"rlhf_comment,omitempty"`
	UserSatisfaction *float64           `json:"user_satisfaction,omitempty"`
	QuerySuccess     *bool              `json:"query_success,omitempty"`
	LatencyMS        *float64           `json:"latency_ms,omitempty"`
	ActualCostUSD    *float64           `json:"actual_cost_usd,omitempty"`
	ProviderError    bool               `json:"provider_error"`
	ParsedFeatures   parsedRLHFFeatures `json:"parsed_features"`
}

// ── Reward constants (mirror reward.rs weights) ───────────────────────────────

const (
	rewardWeightFeedback = 0.60
	rewardWeightLatency  = 0.20
	rewardWeightCost     = 0.20
	latencyRefMS         = 60_000.0
	costRefUSD           = 5.0
)

// ── RLHF comment parser ───────────────────────────────────────────────────────

var rlhfPositiveKeywords = []string{
	"great", "good", "excellent", "perfect", "accurate", "clear", "smooth",
	"amazing", "love", "liked", "impressive", "beautiful", "realistic",
	"natural", "crisp", "sharp", "fluent", "responsive", "fast", "quick",
}

var rlhfNegativeKeywords = []string{
	"bad", "poor", "wrong", "blurry", "slow", "error", "failed", "incorrect",
	"terrible", "inaccurate", "ugly", "glitch", "stuttering", "frozen",
	"weird", "distorted", "artifacts", "broken", "awful", "horrible",
}

// topicRules maps topic names to their keyword triggers.
// Ordered slice so topic extraction is deterministic without a sort.
var topicRules = []struct {
	topic    string
	keywords []string
}{
	{"accuracy", []string{"accurate", "correct", "match", "align", "wrong", "incorrect", "inaccurate", "prompt", "follow"}},
	{"cost", []string{"expensive", "cheap", "price", "value", "affordable", "cost"}},
	{"motion", []string{"motion", "movement", "jitter", "stable", "fluid", "animation", "stutter"}},
	{"performance", []string{"latency", "speed", "quick", "fast", "slow", "response", "responsive"}},
	{"quality", []string{"quality", "resolution", "detail", "clarity", "sharp", "crisp", "blur"}},
}

// issueRules maps one or more trigger phrases to the function that sets the
// corresponding flag.  A single substring match on any phrase fires the flag.
// Ordered to match the spec; each rule is checked independently so a comment
// can trigger multiple flags.
var issueRules = []struct {
	phrases []string
	set     func(*issueFlags)
}{
	{
		phrases: []string{"inaccurate", "not accurate", "hallucination", "hallucinated", "factually wrong", "made up"},
		set:     func(f *issueFlags) { f.AccuracyIssue = true },
	},
	{
		phrases: []string{"slow", "latency", "took too long", "too slow", "took forever"},
		set:     func(f *issueFlags) { f.LatencyIssue = true },
	},
	{
		phrases: []string{"outdated", "stale", "out of date", "not current", "old information", "not fresh"},
		set:     func(f *issueFlags) { f.FreshnessIssue = true },
	},
	{
		phrases: []string{"motion bad", "bad motion", "jitter", "weird movement", "jittery", "unnatural motion", "flickering"},
		set:     func(f *issueFlags) { f.MotionIssue = true },
	},
	{
		phrases: []string{"character changed", "inconsistent", "character inconsistent", "face changed"},
		set:     func(f *issueFlags) { f.CharacterConsistencyIssue = true },
	},
	{
		phrases: []string{"wrong", "didn't follow", "did not follow", "not what i asked", "doesn't match", "does not match", "ignored the prompt", "off prompt"},
		set:     func(f *issueFlags) { f.PromptFollowingIssue = true },
	},
	{
		phrases: []string{"blurry", "artifact", "distorted", "pixelated", "grainy", "noisy", "low resolution"},
		set:     func(f *issueFlags) { f.VisualQualityIssue = true },
	},
	{
		phrases: []string{"provider", "api", "error", "failed"},
		set:     func(f *issueFlags) { f.ProviderIssue = true },
	},
	{
		phrases: []string{"expensive", "cost"},
		set:     func(f *issueFlags) { f.CostIssue = true },
	},
	{
		phrases: []string{"unsafe", "policy"},
		set:     func(f *issueFlags) { f.SafetyIssue = true },
	},
	{
		phrases: []string{"wrong format", "wrong aspect", "wrong size", "wrong resolution", "bad format", "format issue", "wrong orientation"},
		set:     func(f *issueFlags) { f.FormatIssue = true },
	},
}

// detectIssues runs keyword rules against the lowercased comment and returns
// populated issue flags including computed severity.
// Pure function — no I/O.
func detectIssues(text string) issueFlags {
	var flags issueFlags
	for _, rule := range issueRules {
		for _, phrase := range rule.phrases {
			if strings.Contains(text, phrase) {
				rule.set(&flags)
				break
			}
		}
	}
	flags.Severity = issueSeverity(flags)
	return flags
}

// issueSeverity maps active flag count to a severity string.
func issueSeverity(f issueFlags) string {
	count := 0
	for _, active := range []bool{
		f.AccuracyIssue, f.LatencyIssue, f.FreshnessIssue, f.MotionIssue,
		f.CharacterConsistencyIssue, f.PromptFollowingIssue, f.VisualQualityIssue,
		f.ProviderIssue, f.CostIssue, f.SafetyIssue, f.FormatIssue,
	} {
		if active {
			count++
		}
	}
	switch {
	case count == 0:
		return "none"
	case count == 1:
		return "low"
	case count <= 3:
		return "medium"
	default:
		return "high"
	}
}

// parseRLHFComment extracts structured features from a free-text RLHF comment.
// Pure function — no I/O.
func parseRLHFComment(comment string) parsedRLHFFeatures {
	text := strings.ToLower(comment)

	var posFound, negFound []string
	for _, kw := range rlhfPositiveKeywords {
		if strings.Contains(text, kw) {
			posFound = append(posFound, kw)
		}
	}
	for _, kw := range rlhfNegativeKeywords {
		if strings.Contains(text, kw) {
			negFound = append(negFound, kw)
		}
	}

	var topics []string
	for _, rule := range topicRules {
		for _, kw := range rule.keywords {
			if strings.Contains(text, kw) {
				topics = append(topics, rule.topic)
				break
			}
		}
	}
	sort.Strings(topics)

	posCount := len(posFound)
	negCount := len(negFound)

	var sentiment string
	switch {
	case posCount > 0 && negCount > 0:
		sentiment = "mixed"
	case posCount > 0:
		sentiment = "positive"
	case negCount > 0:
		sentiment = "negative"
	default:
		sentiment = "neutral"
	}

	var qualitySignal float64
	switch sentiment {
	case "positive":
		qualitySignal = math.Min(1.0, 0.65+float64(posCount)*0.05)
	case "negative":
		qualitySignal = math.Max(0.0, 0.35-float64(negCount)*0.05)
	case "mixed":
		qualitySignal = clampF(0.50+float64(posCount-negCount)*0.05, 0, 1)
	default:
		qualitySignal = 0.50
	}

	totalSignals := posCount + negCount + len(topics)
	confidence := math.Min(1.0, float64(totalSignals)*0.20)
	if totalSignals == 0 {
		confidence = 0.10
	}

	return parsedRLHFFeatures{
		Sentiment:        sentiment,
		QualitySignal:    qualitySignal,
		KeywordsPositive: emptyIfNil(posFound),
		KeywordsNegative: emptyIfNil(negFound),
		Topics:           emptyIfNil(topics),
		Confidence:       confidence,
		Issues:           detectIssues(text),
	}
}

// ── Reward computation ────────────────────────────────────────────────────────

// computeRoutingReward derives an observed reward scalar from feedback signals.
// Pure function — no I/O.
func computeRoutingReward(req routingFeedbackRequest, features parsedRLHFFeatures) computedReward {
	// Feedback component: prefer explicit score, then satisfaction, then comment signal.
	rlhfComp := 0.50
	if req.RLHFScore != nil {
		rlhfComp = *req.RLHFScore
	} else if req.UserSatisfaction != nil {
		rlhfComp = *req.UserSatisfaction
	} else if features.Sentiment != "neutral" {
		rlhfComp = features.QualitySignal
	}
	// Hard cap on hard failure signals.
	if req.ProviderError {
		rlhfComp = math.Min(rlhfComp, 0.10)
	} else if req.QuerySuccess != nil && !*req.QuerySuccess {
		rlhfComp = math.Min(rlhfComp, 0.20)
	}

	// Latency component: 1.0 at 0 ms, 0.0 at latencyRefMS.
	latencyComp := 0.70 // unknown → mildly positive
	if req.LatencyMS != nil {
		latencyComp = 1.0 - clampF(*req.LatencyMS/latencyRefMS, 0, 1)
	}

	// Cost component: 1.0 at $0, 0.0 at costRefUSD.
	costComp := 0.70 // unknown → mildly positive
	if req.ActualCostUSD != nil {
		costComp = 1.0 - clampF(*req.ActualCostUSD/costRefUSD, 0, 1)
	}

	total := clampF(
		rewardWeightFeedback*rlhfComp+rewardWeightLatency*latencyComp+rewardWeightCost*costComp,
		0, 1,
	)

	return computedReward{
		TotalReward:      total,
		RLHFComponent:    rlhfComp,
		LatencyComponent: latencyComp,
		CostComponent:    costComp,
		Weights: map[string]float64{
			"rlhf":    rewardWeightFeedback,
			"latency": rewardWeightLatency,
			"cost":    rewardWeightCost,
		},
		Breakdown: map[string]float64{
			"rlhf_contribution":    rewardWeightFeedback * rlhfComp,
			"latency_contribution": rewardWeightLatency * latencyComp,
			"cost_contribution":    rewardWeightCost * costComp,
		},
	}
}

// ── Validation ────────────────────────────────────────────────────────────────

func validateRoutingFeedbackRequest(req *routingFeedbackRequest) error {
	if strings.TrimSpace(req.RequestID) == "" {
		return errors.New("request_id is required")
	}
	if req.RLHFScore != nil && (*req.RLHFScore < 0 || *req.RLHFScore > 1) {
		return errors.New("rlhf_score must be between 0 and 1")
	}
	if req.UserSatisfaction != nil && (*req.UserSatisfaction < 0 || *req.UserSatisfaction > 1) {
		return errors.New("user_satisfaction must be between 0 and 1")
	}
	if req.LatencyMS != nil && *req.LatencyMS < 0 {
		return errors.New("latency_ms must be non-negative")
	}
	if req.ActualCostUSD != nil && *req.ActualCostUSD < 0 {
		return errors.New("actual_cost_usd must be non-negative")
	}
	return nil
}

// ── Handler ───────────────────────────────────────────────────────────────────

func (s *appState) routingFeedback(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	var req routingFeedbackRequest
	if err := decodeJSON(r, &req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid json body")
		return
	}
	if err := validateRoutingFeedbackRequest(&req); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}

	// Step 1: verify request_id exists and pull its generation_id.
	var routingEventIDStr string
	var genIDStr *string
	err := s.db.QueryRow(ctx,
		`SELECT id::text, generation_id::text FROM routing_events WHERE request_id = $1`,
		req.RequestID,
	).Scan(&routingEventIDStr, &genIDStr)
	if errors.Is(err, pgx.ErrNoRows) {
		writeError(w, http.StatusNotFound, "request_id not found")
		return
	}
	if err != nil {
		s.logger.Error("routing_events lookup failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	// Resolve generation_id for the feedback row (nil → SQL NULL).
	var feedbackGenID any
	if genIDStr != nil {
		if parsed, parseErr := uuid.Parse(*genIDStr); parseErr == nil {
			feedbackGenID = parsed
		}
	}

	// Steps 2–3: pure computation, no I/O.
	features := parseRLHFComment(req.RLHFComment)
	reward := computeRoutingReward(req, features)

	// Marshal JSONB payloads.
	featuresJSON, err := json.Marshal(features)
	if err != nil {
		s.logger.Error("marshal features json failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	rewardJSON, err := json.Marshal(reward)
	if err != nil {
		s.logger.Error("marshal reward json failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	rlhfJSON, err := json.Marshal(routingEventRLHF{
		RLHFScore:        req.RLHFScore,
		RLHFLabel:        req.RLHFLabel,
		RLHFComment:      req.RLHFComment,
		UserSatisfaction: req.UserSatisfaction,
		QuerySuccess:     req.QuerySuccess,
		LatencyMS:        req.LatencyMS,
		ActualCostUSD:    req.ActualCostUSD,
		ProviderError:    req.ProviderError,
		ParsedFeatures:   features,
	})
	if err != nil {
		s.logger.Error("marshal rlhf json failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	// Steps 4–5: insert feedback + update routing_events atomically.
	tx, err := s.db.Begin(ctx)
	if err != nil {
		s.logger.Error("begin transaction failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	defer tx.Rollback(ctx)

	var feedbackID string
	err = tx.QueryRow(ctx, `
		INSERT INTO routing_feedback (
			request_id, generation_id,
			rlhf_score, rlhf_label, rlhf_comment,
			user_satisfaction, query_success,
			latency_ms, actual_cost_usd, provider_error,
			parsed_features, computed_reward
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::jsonb,$12::jsonb)
		RETURNING id::text
	`,
		req.RequestID,
		feedbackGenID,
		req.RLHFScore,
		nullableString(req.RLHFLabel),
		nullableString(req.RLHFComment),
		req.UserSatisfaction,
		req.QuerySuccess,
		req.LatencyMS,
		req.ActualCostUSD,
		req.ProviderError,
		featuresJSON,
		rewardJSON,
	).Scan(&feedbackID)
	if err != nil {
		s.logger.Error("insert routing_feedback failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	_, err = tx.Exec(ctx, `
		UPDATE routing_events
		SET rlhf = $1::jsonb, reward = $2::jsonb, updated_at = now()
		WHERE request_id = $3
	`, rlhfJSON, rewardJSON, req.RequestID)
	if err != nil {
		s.logger.Error("update routing_events failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	if err := tx.Commit(ctx); err != nil {
		s.logger.Error("commit transaction failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	writeJSON(w, http.StatusCreated, routingFeedbackResponse{
		FeedbackID:     feedbackID,
		RequestID:      req.RequestID,
		ParsedFeatures: features,
		ComputedReward: reward,
	})
}

// ── Helpers ───────────────────────────────────────────────────────────────────

func clampF(v, lo, hi float64) float64 {
	return math.Max(lo, math.Min(hi, v))
}

func emptyIfNil(s []string) []string {
	if s == nil {
		return []string{}
	}
	return s
}
