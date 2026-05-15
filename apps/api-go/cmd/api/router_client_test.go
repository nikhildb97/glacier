package main

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"
)

func TestRouterRetryBackoff(t *testing.T) {
	cases := []struct {
		attempt int
		want    time.Duration
	}{
		{0, 0},
		{-1, 0},
		{1, 100 * time.Millisecond},
		{2, 400 * time.Millisecond},
		{3, 1600 * time.Millisecond},
		{10, 1600 * time.Millisecond},
	}
	for _, c := range cases {
		if got := routerRetryBackoff(c.attempt); got != c.want {
			t.Errorf("routerRetryBackoff(%d) = %v, want %v", c.attempt, got, c.want)
		}
	}
}

func TestRouterBreakerStartsClosed(t *testing.T) {
	rb := newRouterBreaker(routerBreakerSettings{})
	if !rb.allow() {
		t.Fatal("fresh breaker should allow")
	}
}

func TestRouterBreakerOpensWhenFailureRateExceedsThreshold(t *testing.T) {
	now := time.Unix(1000, 0)
	rb := newRouterBreaker(routerBreakerSettings{
		Window:    60 * time.Second,
		Cooldown:  30 * time.Second,
		MinTotal:  4,
		Threshold: 0.5,
		Now:       func() time.Time { return now },
	})
	// 1 success then 3 failures -> 75% failure rate over 4 samples > 50%.
	rb.record(true)
	rb.record(false)
	rb.record(false)
	rb.record(false)
	if rb.allow() {
		t.Fatal("breaker should be open after >50% failure rate")
	}
}

func TestRouterBreakerStaysClosedBelowMinSamples(t *testing.T) {
	now := time.Unix(1000, 0)
	rb := newRouterBreaker(routerBreakerSettings{
		Window:    60 * time.Second,
		Cooldown:  30 * time.Second,
		MinTotal:  10,
		Threshold: 0.5,
		Now:       func() time.Time { return now },
	})
	for i := 0; i < 9; i++ {
		rb.record(false)
	}
	if !rb.allow() {
		t.Fatal("breaker should not open below MinTotal samples")
	}
}

func TestRouterBreakerHalfOpenProbeSuccessClosesBreaker(t *testing.T) {
	current := time.Unix(1000, 0)
	rb := newRouterBreaker(routerBreakerSettings{
		Window:    60 * time.Second,
		Cooldown:  30 * time.Second,
		MinTotal:  4,
		Threshold: 0.5,
		Now:       func() time.Time { return current },
	})
	rb.record(false)
	rb.record(false)
	rb.record(false)
	rb.record(false)
	if rb.allow() {
		t.Fatal("breaker should be open")
	}
	current = current.Add(31 * time.Second)
	if !rb.allow() {
		t.Fatal("breaker should allow probe after cooldown")
	}
	rb.record(true)
	if !rb.allow() {
		t.Fatal("breaker should be closed after successful probe")
	}
}

func TestRouterBreakerHalfOpenProbeFailureReopens(t *testing.T) {
	current := time.Unix(1000, 0)
	rb := newRouterBreaker(routerBreakerSettings{
		Window:    60 * time.Second,
		Cooldown:  30 * time.Second,
		MinTotal:  4,
		Threshold: 0.5,
		Now:       func() time.Time { return current },
	})
	for i := 0; i < 4; i++ {
		rb.record(false)
	}
	current = current.Add(31 * time.Second)
	if !rb.allow() {
		t.Fatal("breaker should allow probe after cooldown")
	}
	rb.record(false)
	if rb.allow() {
		t.Fatal("breaker should re-open after failed probe")
	}
}

// ---- callRouter integration tests --------------------------------------

type routerHandler struct {
	hits     atomic.Int32
	statuses []int
	body     []byte
}

func (h *routerHandler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	idx := h.hits.Add(1) - 1
	status := h.statuses[len(h.statuses)-1]
	if int(idx) < len(h.statuses) {
		status = h.statuses[idx]
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_, _ = w.Write(h.body)
}

func newSuccessBody() []byte {
	resp := routerResponse{
		SelectedModelID:         uuid.New().String(),
		EstimatedCostCents:      50,
		EstimatedLatencySeconds: 5,
		DecisionVersion:         "v1",
		Reason:                  "test",
		Candidates:              []any{},
		Weights:                 map[string]any{},
	}
	b, _ := json.Marshal(resp)
	return b
}

func newSuccessBodyWithAdaptive() []byte {
	whyNot := "kling_v1 had a lower composite score (0.720 vs 0.850)."
	resp := routerResponse{
		SelectedModelID:         uuid.New().String(),
		EstimatedCostCents:      20,
		EstimatedLatencySeconds: 8,
		DecisionVersion:         "v1",
		Reason:                  "test",
		Candidates:              []any{},
		Weights:                 map[string]any{},
		Adaptive: &adaptiveRouting{
			CandidateScores: []candidateScore{
				{
					ActionID:          uuid.New().String(),
					ActionType:        "model_route",
					Provider:          "runway",
					ModelName:         "runway_gen3",
					RouteClass:        "quality_path",
					BaseRouterScore:   0.850,
					QualityScore:      0.85,
					CostEstimate:      20,
					LatencyEstimateMS: 8000,
					ReliabilityScore:  0.92,
					UseCaseMatchScore: 1.0,
					CapabilityMatch:   true,
					RiskNotes:         []string{},
					PredictedReward:   0.80,
					Uncertainty:       0.12,
				},
			},
			BanditMetadata: &banditMetadata{
				PolicyName:       "ucb",
				ExplorationRate:  0.10,
				WasExploration:   false,
				ArmIndex:         0,
				ArmScore:         0.84,
				ContextFeatures:  []string{"use_case_cinematic"},
				PropensityScore:  1.0,
				SelectedActionID: uuid.New().String(),
				SelectionReason:  "ucb_highest_bandit_score",
				Beta:             0.50,
				PredictedReward:  0.80,
				Uncertainty:      0.12,
				FinalBanditScore: 0.84,
				SampledReward:    0.0,
				DriftScore:       0.05,
				EffectiveEpsilon: 0.0,
			},
			OperatorExplanation: &operatorExplanation{
				Summary:               "runway_gen3 selected via ucb exploitation — optimized for output quality.",
				WhyThisModel:          "Leads on quality score 0.85, use-case match 1.00.",
				WhyNotRunnerUp:        &whyNot,
				MainMetricsConsidered: []string{"quality_score", "cost_estimate", "latency_estimate", "use_case_match_score", "reliability_score", "predicted_reward", "uncertainty"},
				Tradeoffs:             []string{},
				Risks:                 []string{},
				RecommendedMonitoring: []string{"Monitor RLHF feedback for runway_gen3 on this use case."},
				Confidence:            "high",
			},
			DriftMetrics: &driftMetrics{
				DriftScore:      0.05,
				UseCaseMixDrift: 0.02,
				ModelMixDrift:   0.01,
			},
		},
	}
	b, _ := json.Marshal(resp)
	return b
}

func newTestState(serverURL string) *appState {
	cfg := config{
		routerURL:     serverURL,
		routerTimeout: 2 * time.Second,
	}
	return &appState{
		cfg:           cfg,
		httpClient:    &http.Client{Timeout: 2 * time.Second},
		routerBreaker: newRouterBreaker(routerBreakerSettings{}),
		logger:        slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
}

func minimalRouterReq() createGenerationRequest {
	return createGenerationRequest{
		Prompt:          "p",
		Intent:          "product_ad",
		Priority:        "balanced",
		DurationSeconds: 5,
		AspectRatio:     "9:16",
	}
}

func TestCallRouterRetriesOn5xxThenSucceeds(t *testing.T) {
	h := &routerHandler{statuses: []int{500, 500, 200}, body: newSuccessBody()}
	srv := httptest.NewServer(h)
	defer srv.Close()
	state := newTestState(srv.URL)

	resp, err := state.callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("expected success after retries, got: %v", err)
	}
	if resp.SelectedModelID == "" {
		t.Fatal("expected non-empty selected_model_id")
	}
	if got := h.hits.Load(); got != 3 {
		t.Fatalf("expected 3 attempts (1 + 2 retries), got %d", got)
	}
}

func TestCallRouterDoesNotRetryOn4xx(t *testing.T) {
	h := &routerHandler{statuses: []int{422}, body: []byte(`{"error":"no eligible models"}`)}
	srv := httptest.NewServer(h)
	defer srv.Close()
	state := newTestState(srv.URL)

	_, err := state.callRouter(context.Background(), minimalRouterReq())
	if err == nil {
		t.Fatal("expected error from 4xx response")
	}
	var ae *apiError
	if !errors.As(err, &ae) || ae.StatusCode != http.StatusUnprocessableEntity {
		t.Fatalf("expected apiError 422, got %v", err)
	}
	if got := h.hits.Load(); got != 1 {
		t.Fatalf("expected exactly 1 attempt for 4xx, got %d", got)
	}
}

func TestCallRouterFailsAfterAllRetriesExhausted(t *testing.T) {
	h := &routerHandler{statuses: []int{503}, body: []byte(`{"error":"router down"}`)}
	srv := httptest.NewServer(h)
	defer srv.Close()
	state := newTestState(srv.URL)

	_, err := state.callRouter(context.Background(), minimalRouterReq())
	if err == nil {
		t.Fatal("expected error after retries exhausted")
	}
	if got := h.hits.Load(); got != 1+maxRouterRetries {
		t.Fatalf("expected %d attempts, got %d", 1+maxRouterRetries, got)
	}
}

func TestCallRouterCircuitBreakerFailsFastWhenOpen(t *testing.T) {
	h := &routerHandler{statuses: []int{503}, body: []byte(`{"error":"down"}`)}
	srv := httptest.NewServer(h)
	defer srv.Close()
	state := newTestState(srv.URL)
	// Pre-open the breaker by recording enough failures.
	now := time.Unix(1000, 0)
	state.routerBreaker = newRouterBreaker(routerBreakerSettings{
		Window:    60 * time.Second,
		Cooldown:  30 * time.Second,
		MinTotal:  4,
		Threshold: 0.5,
		Now:       func() time.Time { return now },
	})
	for i := 0; i < 4; i++ {
		state.routerBreaker.record(false)
	}

	_, err := state.callRouter(context.Background(), minimalRouterReq())
	var ae *apiError
	if !errors.As(err, &ae) || ae.StatusCode != http.StatusServiceUnavailable {
		t.Fatalf("expected 503 fast-fail, got %v", err)
	}
	if got := h.hits.Load(); got != 0 {
		t.Fatalf("expected zero HTTP attempts when breaker open, got %d", got)
	}
}

// TestCallRouterParsesOperatorExplanation verifies that a response containing
// the optional adaptive block (with operator_explanation) is decoded correctly
// and all eight explanation fields are populated.
func TestCallRouterParsesOperatorExplanation(t *testing.T) {
	h := &routerHandler{statuses: []int{200}, body: newSuccessBodyWithAdaptive()}
	srv := httptest.NewServer(h)
	defer srv.Close()

	resp, err := newTestState(srv.URL).callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}

	if resp.Adaptive == nil {
		t.Fatal("expected Adaptive to be non-nil")
	}
	ex := resp.Adaptive.OperatorExplanation
	if ex == nil {
		t.Fatal("expected OperatorExplanation to be non-nil")
	}
	if ex.Summary == "" {
		t.Error("Summary should not be empty")
	}
	if ex.WhyThisModel == "" {
		t.Error("WhyThisModel should not be empty")
	}
	if ex.WhyNotRunnerUp == nil || *ex.WhyNotRunnerUp == "" {
		t.Error("WhyNotRunnerUp should be a non-empty string")
	}
	if len(ex.MainMetricsConsidered) == 0 {
		t.Error("MainMetricsConsidered should not be empty")
	}
	if ex.Confidence == "" {
		t.Error("Confidence should not be empty")
	}
	// Tradeoffs and Risks may be empty slices — just confirm they decoded (not nil).
	if ex.Tradeoffs == nil {
		t.Error("Tradeoffs should decode to a non-nil slice")
	}
	if ex.Risks == nil {
		t.Error("Risks should decode to a non-nil slice")
	}
	if len(ex.RecommendedMonitoring) == 0 {
		t.Error("RecommendedMonitoring should contain at least one item")
	}
}

// TestCallRouterBackwardCompatWithoutAdaptive confirms that responses that
// omit the adaptive block (pre-feature responses) still parse correctly and
// leave Adaptive as nil without affecting the core routing fields.
func TestCallRouterBackwardCompatWithoutAdaptive(t *testing.T) {
	h := &routerHandler{statuses: []int{200}, body: newSuccessBody()}
	srv := httptest.NewServer(h)
	defer srv.Close()

	resp, err := newTestState(srv.URL).callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	if resp.Adaptive != nil {
		t.Errorf("expected Adaptive to be nil when absent from response, got %+v", resp.Adaptive)
	}
	if resp.SelectedModelID == "" {
		t.Error("SelectedModelID should still be populated")
	}
}

// TestCallRouterAdaptiveScalarsPromoted verifies that the seven scalar fields
// on adaptiveRouting are correctly promoted from BanditMetadata after decoding.
func TestCallRouterAdaptiveScalarsPromoted(t *testing.T) {
	h := &routerHandler{statuses: []int{200}, body: newSuccessBodyWithAdaptive()}
	srv := httptest.NewServer(h)
	defer srv.Close()

	resp, err := newTestState(srv.URL).callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	a := resp.Adaptive
	if a == nil {
		t.Fatal("expected Adaptive to be non-nil")
	}

	if a.PolicyType != "ucb" {
		t.Errorf("PolicyType: want %q, got %q", "ucb", a.PolicyType)
	}
	if a.PredictedReward != 0.80 {
		t.Errorf("PredictedReward: want 0.80, got %v", a.PredictedReward)
	}
	if a.Uncertainty != 0.12 {
		t.Errorf("Uncertainty: want 0.12, got %v", a.Uncertainty)
	}
	if a.FinalBanditScore != 0.84 {
		t.Errorf("FinalBanditScore: want 0.84, got %v", a.FinalBanditScore)
	}
	if a.DriftScore != 0.05 {
		t.Errorf("DriftScore: want 0.05, got %v", a.DriftScore)
	}
	if a.Exploration {
		t.Error("Exploration: want false, got true")
	}
	if a.RewardPrior != 0.10 {
		t.Errorf("RewardPrior: want 0.10 (exploration_rate), got %v", a.RewardPrior)
	}
}

// TestCallRouterParsesBanditMetadata verifies that all banditMetadata fields
// decode correctly from the "selection" JSON object.
func TestCallRouterParsesBanditMetadata(t *testing.T) {
	h := &routerHandler{statuses: []int{200}, body: newSuccessBodyWithAdaptive()}
	srv := httptest.NewServer(h)
	defer srv.Close()

	resp, err := newTestState(srv.URL).callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	bm := resp.Adaptive.BanditMetadata
	if bm == nil {
		t.Fatal("expected BanditMetadata to be non-nil")
	}
	if bm.PolicyName != "ucb" {
		t.Errorf("PolicyName: want %q, got %q", "ucb", bm.PolicyName)
	}
	if bm.SelectionReason != "ucb_highest_bandit_score" {
		t.Errorf("SelectionReason: want %q, got %q", "ucb_highest_bandit_score", bm.SelectionReason)
	}
	if bm.Beta != 0.50 {
		t.Errorf("Beta: want 0.50, got %v", bm.Beta)
	}
	if bm.PropensityScore != 1.0 {
		t.Errorf("PropensityScore: want 1.0, got %v", bm.PropensityScore)
	}
	if len(bm.ContextFeatures) == 0 {
		t.Error("ContextFeatures should not be empty")
	}
	if bm.SelectedActionID == "" {
		t.Error("SelectedActionID should not be empty")
	}
}

// TestCallRouterParsesDriftMetrics verifies that the driftMetrics sub-object
// decodes correctly from the "drift" JSON object.
func TestCallRouterParsesDriftMetrics(t *testing.T) {
	h := &routerHandler{statuses: []int{200}, body: newSuccessBodyWithAdaptive()}
	srv := httptest.NewServer(h)
	defer srv.Close()

	resp, err := newTestState(srv.URL).callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	dm := resp.Adaptive.DriftMetrics
	if dm == nil {
		t.Fatal("expected DriftMetrics to be non-nil")
	}
	if dm.DriftScore != 0.05 {
		t.Errorf("DriftScore: want 0.05, got %v", dm.DriftScore)
	}
	// Optional per-metric fields should be nil when absent.
	if dm.ErrorDrift != nil {
		t.Errorf("ErrorDrift: want nil, got %v", *dm.ErrorDrift)
	}
	if dm.LatencyDrift != nil {
		t.Errorf("LatencyDrift: want nil, got %v", *dm.LatencyDrift)
	}
}

// TestCallRouterParsesCandidateScores verifies that the typed candidateScore
// slice decodes correctly from the "candidates" array in the adaptive block.
func TestCallRouterParsesCandidateScores(t *testing.T) {
	h := &routerHandler{statuses: []int{200}, body: newSuccessBodyWithAdaptive()}
	srv := httptest.NewServer(h)
	defer srv.Close()

	resp, err := newTestState(srv.URL).callRouter(context.Background(), minimalRouterReq())
	if err != nil {
		t.Fatalf("unexpected error: %v", err)
	}
	cs := resp.Adaptive.CandidateScores
	if len(cs) != 1 {
		t.Fatalf("expected 1 candidate score, got %d", len(cs))
	}
	c := cs[0]
	if c.ModelName != "runway_gen3" {
		t.Errorf("ModelName: want %q, got %q", "runway_gen3", c.ModelName)
	}
	if c.RouteClass != "quality_path" {
		t.Errorf("RouteClass: want %q, got %q", "quality_path", c.RouteClass)
	}
	if !c.CapabilityMatch {
		t.Error("CapabilityMatch: want true")
	}
	if c.PredictedReward != 0.80 {
		t.Errorf("PredictedReward: want 0.80, got %v", c.PredictedReward)
	}
	if c.RiskNotes == nil {
		t.Error("RiskNotes should decode to a non-nil slice")
	}
}

// ── buildRoutingEventParams unit tests ───────────────────────────────────────

func minimalRouteResp() routerResponse {
	return routerResponse{
		SelectedModelID:         uuid.New().String(),
		SelectedModelSlug:       "runway_gen3",
		EstimatedCostCents:      20,
		EstimatedLatencySeconds: 8,
		PolicyUsed:              "balanced",
		Candidates:              []any{},
		Weights:                 map[string]any{"quality": 0.4},
	}
}

// TestBuildRoutingEventParamsWithAdaptive verifies provider and route are taken
// from the winning bandit arm's candidateScore entry.
func TestBuildRoutingEventParamsWithAdaptive(t *testing.T) {
	rr := minimalRouteResp()
	rr.SelectedModelSlug = "kling_v1"
	rr.Adaptive = &adaptiveRouting{
		CandidateScores: []candidateScore{
			{Provider: "runway", RouteClass: "quality_path"},
			{Provider: "kling", RouteClass: "cost_path"},
		},
		BanditMetadata: &banditMetadata{ArmIndex: 1},
	}

	genID := uuid.New()
	userID := uuid.New()
	p := buildRoutingEventParams("test prompt", "product_ad", &genID, userID, rr)

	if p.chosenProvider != "kling" {
		t.Errorf("chosenProvider: want %q, got %q", "kling", p.chosenProvider)
	}
	if p.chosenRoute != "cost_path" {
		t.Errorf("chosenRoute: want %q, got %q", "cost_path", p.chosenRoute)
	}
	if p.prompt != "test prompt" {
		t.Errorf("prompt: want %q, got %q", "test prompt", p.prompt)
	}
	if p.useCase != "product_ad" {
		t.Errorf("useCase: want %q, got %q", "product_ad", p.useCase)
	}
}

// TestBuildRoutingEventParamsWithoutAdaptive verifies provider falls back to
// the first segment of SelectedModelSlug and route to PolicyUsed.
func TestBuildRoutingEventParamsWithoutAdaptive(t *testing.T) {
	rr := minimalRouteResp()
	rr.SelectedModelSlug = "runway_gen3"
	rr.PolicyUsed = "quality"

	genID := uuid.New()
	p := buildRoutingEventParams("p", "cinematic", &genID, uuid.New(), rr)

	if p.chosenProvider != "runway" {
		t.Errorf("chosenProvider: want %q, got %q", "runway", p.chosenProvider)
	}
	if p.chosenRoute != "quality" {
		t.Errorf("chosenRoute: want %q, got %q", "quality", p.chosenRoute)
	}
}

// TestBuildRoutingEventParamsAdaptiveArmIndexOutOfBounds verifies that an
// out-of-bounds ArmIndex causes a fallback to the slug/policy defaults.
func TestBuildRoutingEventParamsAdaptiveArmIndexOutOfBounds(t *testing.T) {
	rr := minimalRouteResp()
	rr.SelectedModelSlug = "pika_v2"
	rr.PolicyUsed = "speed"
	rr.Adaptive = &adaptiveRouting{
		CandidateScores: []candidateScore{
			{Provider: "pika", RouteClass: "speed_path"},
		},
		BanditMetadata: &banditMetadata{ArmIndex: 99},
	}

	genID := uuid.New()
	p := buildRoutingEventParams("p", "social", &genID, uuid.New(), rr)

	if p.chosenProvider != "pika" {
		t.Errorf("chosenProvider: want %q (slug fallback), got %q", "pika", p.chosenProvider)
	}
	if p.chosenRoute != "speed" {
		t.Errorf("chosenRoute: want %q (policy fallback), got %q", "speed", p.chosenRoute)
	}
}

// TestBuildRoutingEventParamsScoringBreakdownJSON verifies that scoringBreakdown
// is valid JSON containing "weights" and "candidates" keys.
func TestBuildRoutingEventParamsScoringBreakdownJSON(t *testing.T) {
	rr := minimalRouteResp()
	rr.Weights = map[string]any{"quality": 0.4, "cost": 0.3}
	rr.Candidates = []any{"model_a", "model_b"}

	genID := uuid.New()
	p := buildRoutingEventParams("p", "social", &genID, uuid.New(), rr)

	var m map[string]any
	if err := json.Unmarshal(p.scoringBreakdown, &m); err != nil {
		t.Fatalf("scoringBreakdown not valid JSON: %v", err)
	}
	if _, ok := m["weights"]; !ok {
		t.Error("scoringBreakdown missing 'weights' key")
	}
	if _, ok := m["candidates"]; !ok {
		t.Error("scoringBreakdown missing 'candidates' key")
	}
}

// TestBuildRoutingEventParamsNilGenerationID verifies that a nil generationID
// (recommend path, no generation created) sets generationID to nil.
func TestBuildRoutingEventParamsNilGenerationID(t *testing.T) {
	rr := minimalRouteResp()
	p := buildRoutingEventParams("p", "social", nil, uuid.New(), rr)
	if p.generationID != nil {
		t.Errorf("generationID: want nil, got %v", p.generationID)
	}
}

// ── validateRecommendRequest unit tests ──────────────────────────────────────

func TestValidateRecommendRequestMissingPrompt(t *testing.T) {
	req := recommendRequest{UseCase: "cinematic", DurationSeconds: 5, AspectRatio: "16:9", InputType: "text"}
	if err := validateRecommendRequest(&req); err == nil || err.Error() != "prompt is required" {
		t.Errorf("want prompt error, got %v", err)
	}
}

func TestValidateRecommendRequestMissingUseCase(t *testing.T) {
	req := recommendRequest{Prompt: "p", DurationSeconds: 5, AspectRatio: "16:9", InputType: "text"}
	if err := validateRecommendRequest(&req); err == nil || err.Error() != "use_case is required" {
		t.Errorf("want use_case error, got %v", err)
	}
}

func TestValidateRecommendRequestMissingInputType(t *testing.T) {
	req := recommendRequest{Prompt: "p", UseCase: "cinematic", DurationSeconds: 5, AspectRatio: "16:9"}
	if err := validateRecommendRequest(&req); err == nil || err.Error() != "input_type is required" {
		t.Errorf("want input_type error, got %v", err)
	}
}

func TestValidateRecommendRequestDurationTooLarge(t *testing.T) {
	req := recommendRequest{Prompt: "p", UseCase: "cinematic", DurationSeconds: 31, AspectRatio: "16:9", InputType: "text"}
	if err := validateRecommendRequest(&req); err == nil {
		t.Error("want duration error, got nil")
	}
}

func TestValidateRecommendRequestValid(t *testing.T) {
	req := recommendRequest{Prompt: "p", UseCase: "cinematic", DurationSeconds: 5, AspectRatio: "16:9", InputType: "text"}
	if err := validateRecommendRequest(&req); err != nil {
		t.Errorf("unexpected error: %v", err)
	}
}

// ── buildRecommendResponse unit tests ────────────────────────────────────────

func TestBuildRecommendResponseNoAdaptive(t *testing.T) {
	rr := routerResponse{
		SelectedModelSlug:       "runway_gen3",
		EstimatedCostCents:      25,
		EstimatedLatencySeconds: 6,
		Reason:                  "best quality",
		PolicyUsed:              "quality",
		Candidates:              []any{},
		Weights:                 map[string]any{},
	}
	resp := buildRecommendResponse(rr)

	if resp.ChosenModel != "runway_gen3" {
		t.Errorf("ChosenModel: want %q, got %q", "runway_gen3", resp.ChosenModel)
	}
	if resp.Provider != "runway" {
		t.Errorf("Provider: want %q (slug fallback), got %q", "runway", resp.Provider)
	}
	if resp.RouteType != "quality" {
		t.Errorf("RouteType: want %q (policy fallback), got %q", "quality", resp.RouteType)
	}
	if resp.CandidateScores == nil {
		t.Error("CandidateScores should be a non-nil empty slice, not nil")
	}
	if resp.AdaptiveMetadata != nil {
		t.Error("AdaptiveMetadata: want nil when no adaptive block")
	}
	if resp.OperatorExplanation != nil {
		t.Error("OperatorExplanation: want nil when no adaptive block")
	}
}

func TestBuildRecommendResponseWithAdaptive(t *testing.T) {
	rr := minimalRouteResp()
	rr.SelectedModelSlug = "kling_v1"
	rr.PolicyUsed = "balanced"
	rr.Adaptive = &adaptiveRouting{
		CandidateScores: []candidateScore{
			{Provider: "runway", RouteClass: "quality_path"},
			{Provider: "kling", RouteClass: "cost_path"},
		},
		BanditMetadata: &banditMetadata{ArmIndex: 1, PolicyName: "ucb"},
		OperatorExplanation: &operatorExplanation{
			Summary:    "kling selected",
			Confidence: "high",
		},
		DriftMetrics: &driftMetrics{DriftScore: 0.05},
	}

	resp := buildRecommendResponse(rr)

	if resp.Provider != "kling" {
		t.Errorf("Provider: want %q (from arm), got %q", "kling", resp.Provider)
	}
	if resp.RouteType != "cost_path" {
		t.Errorf("RouteType: want %q (from arm), got %q", "cost_path", resp.RouteType)
	}
	if len(resp.CandidateScores) != 2 {
		t.Errorf("CandidateScores: want 2, got %d", len(resp.CandidateScores))
	}
	if resp.OperatorExplanation == nil || resp.OperatorExplanation.Summary != "kling selected" {
		t.Error("OperatorExplanation not populated correctly")
	}
	if resp.AdaptiveMetadata == nil {
		t.Fatal("AdaptiveMetadata: want non-nil")
	}
	if resp.AdaptiveMetadata.Selection == nil || resp.AdaptiveMetadata.Selection.PolicyName != "ucb" {
		t.Error("AdaptiveMetadata.Selection not populated")
	}
	if resp.AdaptiveMetadata.Drift == nil || resp.AdaptiveMetadata.Drift.DriftScore != 0.05 {
		t.Error("AdaptiveMetadata.Drift not populated")
	}
}
