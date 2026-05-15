package main

import (
	"math"
	"testing"
)

// ── helpers ───────────────────────────────────────────────────────────────────

func ptrF(v float64) *float64 { return &v }
func ptrB(v bool) *bool       { return &v }

// ── parseRLHFComment ──────────────────────────────────────────────────────────

func TestParseRLHFCommentEmpty(t *testing.T) {
	f := parseRLHFComment("")
	if f.Sentiment != "neutral" {
		t.Errorf("sentiment: want neutral, got %q", f.Sentiment)
	}
	if f.QualitySignal != 0.50 {
		t.Errorf("quality_signal: want 0.50, got %v", f.QualitySignal)
	}
	if len(f.KeywordsPositive) != 0 {
		t.Errorf("keywords_positive: want empty, got %v", f.KeywordsPositive)
	}
	if len(f.KeywordsNegative) != 0 {
		t.Errorf("keywords_negative: want empty, got %v", f.KeywordsNegative)
	}
	if len(f.Topics) != 0 {
		t.Errorf("topics: want empty, got %v", f.Topics)
	}
}

func TestParseRLHFCommentPositiveSentiment(t *testing.T) {
	f := parseRLHFComment("The output was great and really accurate!")
	if f.Sentiment != "positive" {
		t.Errorf("sentiment: want positive, got %q", f.Sentiment)
	}
	if f.QualitySignal <= 0.65 {
		t.Errorf("quality_signal: want > 0.65 for positive, got %v", f.QualitySignal)
	}
	if len(f.KeywordsPositive) == 0 {
		t.Error("keywords_positive: want non-empty")
	}
	if len(f.KeywordsNegative) != 0 {
		t.Errorf("keywords_negative: want empty for purely positive comment, got %v", f.KeywordsNegative)
	}
}

func TestParseRLHFCommentNegativeSentiment(t *testing.T) {
	f := parseRLHFComment("This is terrible and the output was blurry and wrong.")
	if f.Sentiment != "negative" {
		t.Errorf("sentiment: want negative, got %q", f.Sentiment)
	}
	if f.QualitySignal >= 0.35 {
		t.Errorf("quality_signal: want < 0.35 for negative, got %v", f.QualitySignal)
	}
	if len(f.KeywordsNegative) == 0 {
		t.Error("keywords_negative: want non-empty")
	}
}

func TestParseRLHFCommentMixedSentiment(t *testing.T) {
	f := parseRLHFComment("Quality is great but it was slow and blurry in places.")
	if f.Sentiment != "mixed" {
		t.Errorf("sentiment: want mixed, got %q", f.Sentiment)
	}
}

func TestParseRLHFCommentQualityTopic(t *testing.T) {
	f := parseRLHFComment("The resolution and clarity are excellent.")
	found := false
	for _, topic := range f.Topics {
		if topic == "quality" {
			found = true
			break
		}
	}
	if !found {
		t.Errorf("topics: want 'quality', got %v", f.Topics)
	}
}

func TestParseRLHFCommentPerformanceTopic(t *testing.T) {
	f := parseRLHFComment("The latency was much lower than expected.")
	found := false
	for _, topic := range f.Topics {
		if topic == "performance" {
			found = true
			break
		}
	}
	if !found {
		t.Errorf("topics: want 'performance', got %v", f.Topics)
	}
}

func TestParseRLHFCommentAccuracyTopic(t *testing.T) {
	f := parseRLHFComment("It matched the prompt perfectly and was very accurate.")
	found := false
	for _, topic := range f.Topics {
		if topic == "accuracy" {
			found = true
			break
		}
	}
	if !found {
		t.Errorf("topics: want 'accuracy', got %v", f.Topics)
	}
}

func TestParseRLHFCommentConfidenceScalesWithSignalCount(t *testing.T) {
	fFew := parseRLHFComment("good")
	fMany := parseRLHFComment("excellent accurate crisp quality responsive")
	if fMany.Confidence <= fFew.Confidence {
		t.Errorf("more signals should yield higher confidence: few=%v many=%v",
			fFew.Confidence, fMany.Confidence)
	}
}

func TestParseRLHFCommentNilSlicesReturnEmpty(t *testing.T) {
	f := parseRLHFComment("")
	if f.KeywordsPositive == nil {
		t.Error("KeywordsPositive must not be nil (use empty slice for JSON [])")
	}
	if f.KeywordsNegative == nil {
		t.Error("KeywordsNegative must not be nil")
	}
	if f.Topics == nil {
		t.Error("Topics must not be nil")
	}
}

func TestParseRLHFCommentQualitySignalClampedToOne(t *testing.T) {
	// Pile on positive keywords to drive the formula past 1.0.
	f := parseRLHFComment("great good excellent perfect accurate clear smooth amazing impressive beautiful")
	if f.QualitySignal > 1.0 {
		t.Errorf("quality_signal must not exceed 1.0, got %v", f.QualitySignal)
	}
}

func TestParseRLHFCommentQualitySignalClampedToZero(t *testing.T) {
	f := parseRLHFComment("terrible awful horrible broken blurry wrong failed artifacts distorted frozen weird")
	if f.QualitySignal < 0.0 {
		t.Errorf("quality_signal must not go below 0.0, got %v", f.QualitySignal)
	}
}

// ── detectIssues / issue flags ───────────────────────────────────────────────

func TestDetectIssuesEmptyCommentNoFlags(t *testing.T) {
	f := detectIssues("")
	if f.AccuracyIssue || f.LatencyIssue || f.FreshnessIssue || f.MotionIssue ||
		f.CharacterConsistencyIssue || f.PromptFollowingIssue || f.VisualQualityIssue ||
		f.ProviderIssue || f.CostIssue || f.SafetyIssue || f.FormatIssue {
		t.Error("empty comment: want all flags false")
	}
	if f.Severity != "none" {
		t.Errorf("empty comment: severity want %q, got %q", "none", f.Severity)
	}
}

func TestDetectIssuesLatencyIssue(t *testing.T) {
	cases := []string{
		"it was very slow",
		"the latency is terrible",
		"it took too long to generate",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.LatencyIssue {
			t.Errorf("latency_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesCostIssue(t *testing.T) {
	cases := []string{"way too expensive", "the cost is too high"}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.CostIssue {
			t.Errorf("cost_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesPromptFollowingIssue(t *testing.T) {
	cases := []string{
		"the output was wrong",
		"it didn't follow my instructions",
		"did not follow the prompt",
		"not what i asked for",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.PromptFollowingIssue {
			t.Errorf("prompt_following_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesVisualQualityIssue(t *testing.T) {
	cases := []string{"very blurry output", "visible artifacts", "the image is distorted"}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.VisualQualityIssue {
			t.Errorf("visual_quality_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesCharacterConsistencyIssue(t *testing.T) {
	cases := []string{
		"the character changed between shots",
		"the character is inconsistent",
		"the face changed completely",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.CharacterConsistencyIssue {
			t.Errorf("character_consistency_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesMotionIssue(t *testing.T) {
	cases := []string{
		"the motion bad throughout",
		"there is terrible jitter",
		"weird movement in the clip",
		"the animation is jittery",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.MotionIssue {
			t.Errorf("motion_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesProviderIssue(t *testing.T) {
	cases := []string{
		"it returned a provider error",
		"the api call failed",
		"generation error occurred",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.ProviderIssue {
			t.Errorf("provider_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesSafetyIssue(t *testing.T) {
	cases := []string{"this content is unsafe", "it violated the policy"}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.SafetyIssue {
			t.Errorf("safety_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesAccuracyIssue(t *testing.T) {
	cases := []string{
		"the description is inaccurate",
		"it hallucinated the details",
		"factually wrong output",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.AccuracyIssue {
			t.Errorf("accuracy_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesFreshnessIssue(t *testing.T) {
	cases := []string{
		"the data is outdated",
		"information is stale",
		"out of date content",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.FreshnessIssue {
			t.Errorf("freshness_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesFormatIssue(t *testing.T) {
	cases := []string{
		"it has a wrong format",
		"the wrong aspect ratio was used",
		"format issue with the output",
	}
	for _, c := range cases {
		f := detectIssues(c)
		if !f.FormatIssue {
			t.Errorf("format_issue: want true for %q", c)
		}
	}
}

func TestDetectIssuesMultipleFlagsInOneComment(t *testing.T) {
	comment := "the video was blurry and very slow to generate"
	f := detectIssues(comment)
	if !f.VisualQualityIssue {
		t.Error("want visual_quality_issue from 'blurry'")
	}
	if !f.LatencyIssue {
		t.Error("want latency_issue from 'slow'")
	}
}

func TestDetectIssuesFlagsExposedViaParseRLHFComment(t *testing.T) {
	feat := parseRLHFComment("It was very slow and blurry.")
	if !feat.Issues.LatencyIssue {
		t.Error("parseRLHFComment: want latency_issue")
	}
	if !feat.Issues.VisualQualityIssue {
		t.Error("parseRLHFComment: want visual_quality_issue")
	}
}

// ── issueSeverity ─────────────────────────────────────────────────────────────

func TestIssueSeverityNone(t *testing.T) {
	if s := issueSeverity(issueFlags{}); s != "none" {
		t.Errorf("want none, got %q", s)
	}
}

func TestIssueSeverityLowOneSingleFlag(t *testing.T) {
	f := issueFlags{LatencyIssue: true}
	if s := issueSeverity(f); s != "low" {
		t.Errorf("want low, got %q", s)
	}
}

func TestIssueSeverityMediumTwoFlags(t *testing.T) {
	f := issueFlags{LatencyIssue: true, VisualQualityIssue: true}
	if s := issueSeverity(f); s != "medium" {
		t.Errorf("want medium, got %q", s)
	}
}

func TestIssueSeverityMediumThreeFlags(t *testing.T) {
	f := issueFlags{LatencyIssue: true, VisualQualityIssue: true, CostIssue: true}
	if s := issueSeverity(f); s != "medium" {
		t.Errorf("want medium, got %q", s)
	}
}

func TestIssueSeverityHighFourOrMoreFlags(t *testing.T) {
	f := issueFlags{LatencyIssue: true, VisualQualityIssue: true, CostIssue: true, MotionIssue: true}
	if s := issueSeverity(f); s != "high" {
		t.Errorf("want high, got %q", s)
	}
}

func TestIssueSeverityStoredInStruct(t *testing.T) {
	f := detectIssues("blurry slow artifact")
	if f.Severity != f.Severity { // tautology guard
		t.Error("unexpected")
	}
	// blurry + artifact → visual_quality_issue; slow → latency_issue → 2 flags → medium
	if f.Severity != "medium" {
		t.Errorf("want medium, got %q", f.Severity)
	}
}

// ── computeRoutingReward ──────────────────────────────────────────────────────

func TestComputeRoutingRewardDefaultsWithNoSignals(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1"}
	f := parseRLHFComment("")
	r := computeRoutingReward(req, f)
	// rlhf=0.50*0.60 + latency=0.70*0.20 + cost=0.70*0.20 = 0.30+0.14+0.14 = 0.58
	want := 0.30 + 0.14 + 0.14
	if math.Abs(r.TotalReward-want) > 0.001 {
		t.Errorf("default signals: want %v, got %v", want, r.TotalReward)
	}
}

func TestComputeRoutingRewardAllSignalsGood(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:     "r1",
		RLHFScore:     ptrF(0.90),
		QuerySuccess:  ptrB(true),
		LatencyMS:     ptrF(6_000.0),  // 0.9 component
		ActualCostUSD: ptrF(0.50),     // 0.9 component
	}
	r := computeRoutingReward(req, parseRLHFComment(""))
	if r.TotalReward < 0.85 {
		t.Errorf("good signals: want > 0.85, got %v", r.TotalReward)
	}
}

func TestComputeRoutingRewardProviderErrorCapsRLHF(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:     "r1",
		RLHFScore:     ptrF(0.95),
		ProviderError: true,
	}
	r := computeRoutingReward(req, parseRLHFComment(""))
	if r.RLHFComponent > 0.10 {
		t.Errorf("provider_error: rlhf_component want ≤ 0.10, got %v", r.RLHFComponent)
	}
	if r.TotalReward >= 0.50 {
		t.Errorf("provider_error: total_reward want < 0.50, got %v", r.TotalReward)
	}
}

func TestComputeRoutingRewardQueryFailureCapsRLHF(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:    "r1",
		RLHFScore:    ptrF(0.90),
		QuerySuccess: ptrB(false),
	}
	r := computeRoutingReward(req, parseRLHFComment(""))
	if r.RLHFComponent > 0.20 {
		t.Errorf("query_failure: rlhf_component want ≤ 0.20, got %v", r.RLHFComponent)
	}
}

func TestComputeRoutingRewardHighLatencyReducesComponent(t *testing.T) {
	reqFast := routingFeedbackRequest{RequestID: "r1", LatencyMS: ptrF(1_000.0)}
	reqSlow := routingFeedbackRequest{RequestID: "r1", LatencyMS: ptrF(59_000.0)}
	f := parseRLHFComment("")
	rFast := computeRoutingReward(reqFast, f)
	rSlow := computeRoutingReward(reqSlow, f)
	if rFast.LatencyComponent <= rSlow.LatencyComponent {
		t.Errorf("fast latency should yield higher component: fast=%v slow=%v",
			rFast.LatencyComponent, rSlow.LatencyComponent)
	}
}

func TestComputeRoutingRewardMaxLatencyGivesZeroComponent(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1", LatencyMS: ptrF(latencyRefMS)}
	r := computeRoutingReward(req, parseRLHFComment(""))
	if r.LatencyComponent != 0.0 {
		t.Errorf("latency at reference: want 0.0, got %v", r.LatencyComponent)
	}
}

func TestComputeRoutingRewardHighCostReducesComponent(t *testing.T) {
	reqCheap := routingFeedbackRequest{RequestID: "r1", ActualCostUSD: ptrF(0.10)}
	reqExpensive := routingFeedbackRequest{RequestID: "r1", ActualCostUSD: ptrF(4.90)}
	f := parseRLHFComment("")
	rCheap := computeRoutingReward(reqCheap, f)
	rExpensive := computeRoutingReward(reqExpensive, f)
	if rCheap.CostComponent <= rExpensive.CostComponent {
		t.Errorf("cheap should yield higher cost component: cheap=%v expensive=%v",
			rCheap.CostComponent, rExpensive.CostComponent)
	}
}

func TestComputeRoutingRewardUsesQualitySignalWhenNoRLHFScore(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1"} // no RLHFScore or UserSatisfaction
	f := parseRLHFComment("This is excellent and amazing!")
	r := computeRoutingReward(req, f)
	// positive sentiment → rlhf_component should equal features.QualitySignal
	if math.Abs(r.RLHFComponent-f.QualitySignal) > 0.001 {
		t.Errorf("rlhf_component: want quality_signal=%v, got %v", f.QualitySignal, r.RLHFComponent)
	}
}

func TestComputeRoutingRewardUserSatisfactionPreferredOverComment(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:        "r1",
		UserSatisfaction: ptrF(0.80),
		// Neutral comment — if satisfaction is used, rlhf_component = 0.80
	}
	f := parseRLHFComment("ok")
	r := computeRoutingReward(req, f)
	if math.Abs(r.RLHFComponent-0.80) > 0.001 {
		t.Errorf("rlhf_component: want user_satisfaction 0.80, got %v", r.RLHFComponent)
	}
}

func TestComputeRoutingRewardWeightsSumToOne(t *testing.T) {
	r := computeRoutingReward(routingFeedbackRequest{RequestID: "r1"}, parseRLHFComment(""))
	total := 0.0
	for _, w := range r.Weights {
		total += w
	}
	if math.Abs(total-1.0) > 0.001 {
		t.Errorf("weights must sum to 1.0, got %v", total)
	}
}

func TestComputeRoutingRewardBreakdownSumsToTotal(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:     "r1",
		RLHFScore:     ptrF(0.70),
		LatencyMS:     ptrF(10_000.0),
		ActualCostUSD: ptrF(1.00),
	}
	r := computeRoutingReward(req, parseRLHFComment(""))
	breakdownSum := r.Breakdown["rlhf_contribution"] +
		r.Breakdown["latency_contribution"] +
		r.Breakdown["cost_contribution"]
	if math.Abs(breakdownSum-r.TotalReward) > 0.001 {
		t.Errorf("breakdown sum %v != total_reward %v", breakdownSum, r.TotalReward)
	}
}

func TestComputeRoutingRewardTotalClampedToOne(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID: "r1",
		RLHFScore: ptrF(1.0),
		LatencyMS: ptrF(0.0),
	}
	r := computeRoutingReward(req, parseRLHFComment(""))
	if r.TotalReward > 1.0 {
		t.Errorf("total_reward must not exceed 1.0, got %v", r.TotalReward)
	}
}

func TestComputeRoutingRewardTotalClampedToZero(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:     "r1",
		RLHFScore:     ptrF(0.0),
		ProviderError: true,
		LatencyMS:     ptrF(latencyRefMS),
		ActualCostUSD: ptrF(costRefUSD),
	}
	r := computeRoutingReward(req, parseRLHFComment(""))
	if r.TotalReward < 0.0 {
		t.Errorf("total_reward must not go below 0.0, got %v", r.TotalReward)
	}
}

// ── validateRoutingFeedbackRequest ───────────────────────────────────────────

func TestValidateRoutingFeedbackRequestMissingRequestID(t *testing.T) {
	req := routingFeedbackRequest{}
	if err := validateRoutingFeedbackRequest(&req); err == nil || err.Error() != "request_id is required" {
		t.Errorf("want request_id error, got %v", err)
	}
}

func TestValidateRoutingFeedbackRequestRLHFScoreTooHigh(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1", RLHFScore: ptrF(1.5)}
	if err := validateRoutingFeedbackRequest(&req); err == nil {
		t.Error("want rlhf_score validation error for value > 1")
	}
}

func TestValidateRoutingFeedbackRequestRLHFScoreNegative(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1", RLHFScore: ptrF(-0.1)}
	if err := validateRoutingFeedbackRequest(&req); err == nil {
		t.Error("want rlhf_score validation error for negative value")
	}
}

func TestValidateRoutingFeedbackRequestUserSatisfactionInvalid(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1", UserSatisfaction: ptrF(1.01)}
	if err := validateRoutingFeedbackRequest(&req); err == nil {
		t.Error("want user_satisfaction validation error")
	}
}

func TestValidateRoutingFeedbackRequestNegativeLatency(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1", LatencyMS: ptrF(-1.0)}
	if err := validateRoutingFeedbackRequest(&req); err == nil {
		t.Error("want latency_ms validation error")
	}
}

func TestValidateRoutingFeedbackRequestNegativeCost(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "r1", ActualCostUSD: ptrF(-0.01)}
	if err := validateRoutingFeedbackRequest(&req); err == nil {
		t.Error("want actual_cost_usd validation error")
	}
}

func TestValidateRoutingFeedbackRequestValidMinimal(t *testing.T) {
	req := routingFeedbackRequest{RequestID: "req-abc-123"}
	if err := validateRoutingFeedbackRequest(&req); err != nil {
		t.Errorf("unexpected error for minimal valid request: %v", err)
	}
}

func TestValidateRoutingFeedbackRequestValidFull(t *testing.T) {
	req := routingFeedbackRequest{
		RequestID:        "req-123",
		RLHFScore:        ptrF(0.80),
		RLHFLabel:        "good",
		RLHFComment:      "excellent output",
		UserSatisfaction: ptrF(0.90),
		QuerySuccess:     ptrB(true),
		LatencyMS:        ptrF(5000.0),
		ActualCostUSD:    ptrF(0.25),
		ProviderError:    false,
	}
	if err := validateRoutingFeedbackRequest(&req); err != nil {
		t.Errorf("unexpected error for full valid request: %v", err)
	}
}
