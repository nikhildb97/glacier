package main

import (
	"sync"
	"time"
)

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
