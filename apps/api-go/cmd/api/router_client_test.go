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
