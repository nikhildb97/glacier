package main

import (
	"bytes"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestValidateCreateGenerationRequest(t *testing.T) {
	base := func() createGenerationRequest {
		budget := 100
		return createGenerationRequest{
			ProjectID:        "11111111-1111-1111-1111-111111111111",
			Prompt:           "valid prompt",
			Intent:           "product_ad",
			Priority:         "balanced",
			DurationSeconds:  5,
			AspectRatio:      "9:16",
			BudgetLimitCents: &budget,
			IdempotencyKey:   "demo-1",
		}
	}

	cases := []struct {
		name    string
		mutate  func(*createGenerationRequest)
		wantErr bool
	}{
		{"valid", func(*createGenerationRequest) {}, false},
		{"missing project_id", func(r *createGenerationRequest) { r.ProjectID = "" }, true},
		{"whitespace project_id", func(r *createGenerationRequest) { r.ProjectID = "   " }, true},
		{"empty prompt", func(r *createGenerationRequest) { r.Prompt = "" }, true},
		{"whitespace prompt", func(r *createGenerationRequest) { r.Prompt = "\t\n " }, true},
		{"missing intent", func(r *createGenerationRequest) { r.Intent = "" }, true},
		{"missing priority", func(r *createGenerationRequest) { r.Priority = "" }, true},
		{"missing aspect", func(r *createGenerationRequest) { r.AspectRatio = "" }, true},
		{"zero duration", func(r *createGenerationRequest) { r.DurationSeconds = 0 }, true},
		{"negative duration", func(r *createGenerationRequest) { r.DurationSeconds = -1 }, true},
		{"max duration", func(r *createGenerationRequest) { r.DurationSeconds = 30 }, false},
		{"over max duration", func(r *createGenerationRequest) { r.DurationSeconds = 31 }, true},
		{"negative budget", func(r *createGenerationRequest) {
			n := -1
			r.BudgetLimitCents = &n
		}, true},
		{"zero budget", func(r *createGenerationRequest) {
			n := 0
			r.BudgetLimitCents = &n
		}, false},
		{"long idempotency key", func(r *createGenerationRequest) {
			r.IdempotencyKey = strings.Repeat("x", 129)
		}, true},
		// Step 6: tightened validation now rejects whitespace-only idempotency keys.
		// We can't distinguish "field absent" from "field present, empty" in Go
		// (both decode to the zero value ""), so empty-string remains accepted
		// as a "no idempotency requested" signal — but obvious mistakes like
		// sending "   " are now caught.
		{"empty idempotency key still accepted (cannot distinguish from absent)", func(r *createGenerationRequest) {
			r.IdempotencyKey = ""
		}, false},
		{"whitespace-only idempotency key rejected", func(r *createGenerationRequest) {
			r.IdempotencyKey = "   \t"
		}, true},
		{"long prompt rejected", func(r *createGenerationRequest) {
			r.Prompt = strings.Repeat("a", 8001)
		}, true},
		{"prompt at max length accepted", func(r *createGenerationRequest) {
			r.Prompt = strings.Repeat("a", 8000)
		}, false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			r := base()
			c.mutate(&r)
			err := validateCreateGenerationRequest(&r)
			if (err != nil) != c.wantErr {
				t.Fatalf("got err=%v, wantErr=%v", err, c.wantErr)
			}
		})
	}
}

func TestValidateFeedbackRequest(t *testing.T) {
	base := func() feedbackRequest {
		return feedbackRequest{
			VisualQualityScore:   3,
			PromptFollowingScore: 3,
			MotionScore:          3,
			UsefulnessScore:      3,
		}
	}

	cases := []struct {
		name    string
		mutate  func(*feedbackRequest)
		wantErr bool
	}{
		{"all 1", func(r *feedbackRequest) {
			r.VisualQualityScore, r.PromptFollowingScore = 1, 1
			r.MotionScore, r.UsefulnessScore = 1, 1
		}, false},
		{"all 5", func(r *feedbackRequest) {
			r.VisualQualityScore, r.PromptFollowingScore = 5, 5
			r.MotionScore, r.UsefulnessScore = 5, 5
		}, false},
		{"visual_quality 0", func(r *feedbackRequest) { r.VisualQualityScore = 0 }, true},
		{"visual_quality 6", func(r *feedbackRequest) { r.VisualQualityScore = 6 }, true},
		{"prompt_following 0", func(r *feedbackRequest) { r.PromptFollowingScore = 0 }, true},
		{"motion 6", func(r *feedbackRequest) { r.MotionScore = 6 }, true},
		{"usefulness 0", func(r *feedbackRequest) { r.UsefulnessScore = 0 }, true},
		{"long text_feedback rejected", func(r *feedbackRequest) {
			r.TextFeedback = strings.Repeat("a", 4001)
		}, true},
		{"text_feedback at max length accepted", func(r *feedbackRequest) {
			r.TextFeedback = strings.Repeat("a", 4000)
		}, false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			r := base()
			c.mutate(&r)
			err := validateFeedbackRequest(&r)
			if (err != nil) != c.wantErr {
				t.Fatalf("got err=%v, wantErr=%v", err, c.wantErr)
			}
		})
	}
}

func TestDecodeJSON(t *testing.T) {
	type sample struct {
		A int `json:"a"`
	}

	makeReq := func(body string) *http.Request {
		return httptest.NewRequest(http.MethodPost, "/", strings.NewReader(body))
	}

	t.Run("valid", func(t *testing.T) {
		var s sample
		if err := decodeJSON(makeReq(`{"a":1}`), &s); err != nil {
			t.Fatalf("unexpected err: %v", err)
		}
		if s.A != 1 {
			t.Fatalf("got A=%d, want 1", s.A)
		}
	})

	t.Run("empty body fails", func(t *testing.T) {
		var s sample
		if err := decodeJSON(makeReq(""), &s); err == nil {
			t.Fatal("expected error for empty body")
		}
	})

	t.Run("whitespace-only body fails", func(t *testing.T) {
		var s sample
		if err := decodeJSON(makeReq("   \n\t"), &s); err == nil {
			t.Fatal("expected error for whitespace-only body")
		}
	})

	t.Run("unknown field rejected", func(t *testing.T) {
		var s sample
		if err := decodeJSON(makeReq(`{"a":1,"b":2}`), &s); err == nil {
			t.Fatal("expected error for unknown field")
		}
	})

	t.Run("multiple JSON values rejected", func(t *testing.T) {
		var s sample
		err := decodeJSON(makeReq(`{"a":1}{"a":2}`), &s)
		if err == nil || err.Error() != "multiple json values" {
			t.Fatalf("expected 'multiple json values' error, got: %v", err)
		}
	})

	t.Run("body larger than limit fails", func(t *testing.T) {
		// io.LimitReader silently truncates at 1 MiB. The truncated bytes
		// (1 MiB of 'x') are not valid JSON, so decodeJSON returns a parse
		// error. We don't pin a specific error type — only that some error
		// is returned for an oversized body.
		big := bytes.Repeat([]byte("x"), 1024*1024+1)
		req := httptest.NewRequest(http.MethodPost, "/", io.NopCloser(bytes.NewReader(big)))
		var s sample
		if err := decodeJSON(req, &s); err == nil {
			t.Fatal("expected error for oversized body")
		}
	})

	t.Run("malformed json fails", func(t *testing.T) {
		var s sample
		if err := decodeJSON(makeReq(`{not json}`), &s); err == nil {
			t.Fatal("expected error for malformed JSON")
		}
	})
}

func TestIsAllowedGenerationStatus(t *testing.T) {
	cases := []struct {
		in   string
		want bool
	}{
		{"queued", true},
		{"running", true},
		{"succeeded", true},
		{"failed", true},
		{"cancelled", false},
		{"", false},
		{"QUEUED", false},
		{" queued", false},
	}
	for _, c := range cases {
		t.Run(c.in, func(t *testing.T) {
			if got := isAllowedGenerationStatus(c.in); got != c.want {
				t.Fatalf("isAllowedGenerationStatus(%q) = %v, want %v", c.in, got, c.want)
			}
		})
	}
}

func TestNullableString(t *testing.T) {
	t.Run("empty returns nil", func(t *testing.T) {
		if v := nullableString(""); v != nil {
			t.Fatalf("expected nil for empty string, got %v", v)
		}
	})

	t.Run("whitespace-only returns nil", func(t *testing.T) {
		// Pin: helper trims for emptiness check but only returns nil when the
		// trimmed result is empty. Whitespace-only strings collapse to nil.
		if v := nullableString("   "); v != nil {
			t.Fatalf("expected nil for whitespace-only string, got %v", v)
		}
	})

	t.Run("non-empty preserves surrounding whitespace", func(t *testing.T) {
		// Pin: when the trimmed value is non-empty, the helper returns the
		// ORIGINAL string verbatim, including leading/trailing whitespace.
		if v := nullableString(" hello "); v != " hello " {
			t.Fatalf("expected ' hello ' verbatim, got %v", v)
		}
	})

	t.Run("normal string", func(t *testing.T) {
		if v := nullableString("hello"); v != "hello" {
			t.Fatalf("expected 'hello', got %v", v)
		}
	})
}

func TestIntOrZero(t *testing.T) {
	if v := intOrZero(nil); v != 0 {
		t.Fatalf("expected 0 for nil pointer, got %v", v)
	}
	n := 42
	if v := intOrZero(&n); v != 42 {
		t.Fatalf("expected 42, got %v", v)
	}
}

func TestInRange(t *testing.T) {
	cases := []struct {
		v, lo, hi int
		want      bool
	}{
		{1, 1, 5, true},
		{5, 1, 5, true},
		{0, 1, 5, false},
		{6, 1, 5, false},
		{3, 1, 5, true},
	}
	for _, c := range cases {
		if got := inRange(c.v, c.lo, c.hi); got != c.want {
			t.Errorf("inRange(%d, %d, %d) = %v, want %v", c.v, c.lo, c.hi, got, c.want)
		}
	}
}
