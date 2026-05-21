package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"syscall"
	"time"

	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/joho/godotenv"
	"github.com/redis/go-redis/v9"
)

const (
	defaultDemoUserID   = "11111111-1111-1111-1111-111111111111"
	defaultQueueName    = "generation_jobs"
	defaultRouterURL    = "http://localhost:8081"
	defaultRouterTimout = 5 * time.Second
)

const (
	maxPromptLength         = 8000
	maxIdempotencyKeyLength = 128
	maxTextFeedbackLength   = 4000
)

// Status-event messages that api-go writes directly. Worker-emitted messages
// (running / succeeded / retry / failed) live in apps/worker-rust/src/main.rs;
// keep these two sets distinct — they describe different transitions.
const (
	msgGenerationQueued = "Generation queued for processing"
)

type config struct {
	apiPort       string
	databaseURL   string
	routerURL     string
	routerTimeout time.Duration
	redisAddr     string
	redisPassword string
	queueName     string
	demoUserID    uuid.UUID
}

type appState struct {
	cfg           config
	db            *pgxpool.Pool
	redis         *redis.Client
	httpClient    *http.Client
	routerBreaker *routerBreaker
	logger        *slog.Logger
}

type createGenerationRequest struct {
	ProjectID        string `json:"project_id"`
	Prompt           string `json:"prompt"`
	Intent           string `json:"intent"`
	Priority         string `json:"priority"`
	DurationSeconds  int    `json:"duration_seconds"`
	AspectRatio      string `json:"aspect_ratio"`
	BudgetLimitCents *int   `json:"budget_limit_cents"`
	IdempotencyKey   string `json:"idempotency_key"`
}

type createGenerationResponse struct {
	GenerationID            string  `json:"generation_id"`
	Status                  string  `json:"status"`
	SelectedModel           string  `json:"selected_model"`
	FallbackModel           *string `json:"fallback_model"`
	EstimatedCostCents      int     `json:"estimated_cost_cents"`
	EstimatedLatencySeconds int     `json:"estimated_latency_seconds"`
	Reason                  string  `json:"reason"`
	PolicyUsed              string  `json:"policy_used"`
}

type getGenerationResponse struct {
	GenerationID            string            `json:"generation_id"`
	Status                  string            `json:"status"`
	SelectedModel           *string           `json:"selected_model"`
	FallbackModel           *string           `json:"fallback_model"`
	EstimatedCostCents      *int              `json:"estimated_cost_cents"`
	ActualCostCents         *int              `json:"actual_cost_cents"`
	EstimatedLatencySeconds *int              `json:"estimated_latency_seconds"`
	LatencyMS               *int              `json:"latency_ms"`
	OutputURL               *string           `json:"output_url"`
	Events                  []generationEvent `json:"events"`
}

type generationEvent struct {
	Status string `json:"status"`
	At     string `json:"at"`
}

type generationListItem struct {
	GenerationID            string  `json:"generation_id"`
	Status                  string  `json:"status"`
	SelectedModel           *string `json:"selected_model"`
	FallbackModel           *string `json:"fallback_model"`
	EstimatedCostCents      *int    `json:"estimated_cost_cents"`
	ActualCostCents         *int    `json:"actual_cost_cents"`
	EstimatedLatencySeconds *int    `json:"estimated_latency_seconds"`
	LatencyMS               *int    `json:"latency_ms"`
	OutputURL               *string `json:"output_url"`
	RetryCount              int     `json:"retry_count"`
	CreatedAt               string  `json:"created_at"`
	CompletedAt             *string `json:"completed_at"`
}

type listGenerationsResponse struct {
	Items []generationListItem `json:"items"`
}

type generationStatusSummaryItem struct {
	Status string `json:"status"`
	Count  int    `json:"count"`
}

type generationStatusSummaryResponse struct {
	Items []generationStatusSummaryItem `json:"items"`
}

type feedbackRequest struct {
	VisualQualityScore   int    `json:"visual_quality_score"`
	PromptFollowingScore int    `json:"prompt_following_score"`
	MotionScore          int    `json:"motion_score"`
	UsefulnessScore      int    `json:"usefulness_score"`
	WouldUseAgain        bool   `json:"would_use_again"`
	TextFeedback         string `json:"text_feedback"`
}

type routerRequest struct {
	Prompt           string `json:"prompt"`
	Intent           string `json:"intent"`
	Priority         string `json:"priority"`
	DurationSeconds  int    `json:"duration_seconds"`
	AspectRatio      string `json:"aspect_ratio"`
	BudgetLimitCents *int   `json:"budget_limit_cents"`
	InputType        string `json:"input_type"`
}

type recommendRequest struct {
	Prompt           string `json:"prompt"`
	UseCase          string `json:"use_case"`
	DurationSeconds  int    `json:"duration_seconds"`
	AspectRatio      string `json:"aspect_ratio"`
	InputType        string `json:"input_type"`
	Priority         string `json:"priority"`
	BudgetLimitCents *int   `json:"budget_limit_cents"`
}

type recommendAdaptiveMeta struct {
	Selection        *banditMetadata   `json:"selection,omitempty"`
	RewardPrediction *rewardPrediction `json:"reward_prediction,omitempty"`
	Drift            *driftMetrics     `json:"drift,omitempty"`
}

type recommendResponse struct {
	RequestID               string                 `json:"request_id"`
	ChosenModel             string                 `json:"chosen_model"`
	Provider                string                 `json:"provider"`
	RouteType               string                 `json:"route_type"`
	FallbackModel           *string                `json:"fallback_model,omitempty"`
	CandidateScores         []candidateScore       `json:"candidate_scores"`
	EstimatedCostCents      int                    `json:"estimated_cost_cents"`
	EstimatedLatencySeconds int                    `json:"estimated_latency_seconds"`
	Reason                  string                 `json:"reason"`
	PolicyUsed              string                 `json:"policy_used"`
	AdaptiveMetadata        *recommendAdaptiveMeta `json:"adaptive_metadata,omitempty"`
	OperatorExplanation     *operatorExplanation   `json:"operator_explanation,omitempty"`
}

type routerResponse struct {
	SelectedModelID         string              `json:"selected_model_id"`
	SelectedModelSlug       string              `json:"selected_model_slug"`
	FallbackModelID         *string             `json:"fallback_model_id"`
	FallbackModelSlug       *string             `json:"fallback_model_slug"`
	EstimatedCostCents      int                 `json:"estimated_cost_cents"`
	EstimatedLatencySeconds int                 `json:"estimated_latency_seconds"`
	Reason                  string              `json:"reason"`
	DecisionVersion         string              `json:"decision_version"`
	PolicyUsed              string              `json:"policy_used"`
	Candidates              []any            `json:"candidates"`
	Weights                 map[string]any   `json:"weights"`
	Adaptive                *adaptiveRouting `json:"adaptive,omitempty"`
}

type generationSummary struct {
	GenerationID            string
	Status                  string
	SelectedModel           *string
	FallbackModel           *string
	EstimatedCostCents      *int
	EstimatedLatencySeconds *int
	Reason                  string
	PolicyUsed              string
}

type jobPayload struct {
	GenerationID   string  `json:"generation_id"`
	UserID         string  `json:"user_id"`
	ProjectID      string  `json:"project_id"`
	Prompt         string  `json:"prompt"`
	Intent         string  `json:"intent"`
	Priority       string  `json:"priority"`
	DurationSecond int     `json:"duration_seconds"`
	AspectRatio    string  `json:"aspect_ratio"`
	SelectedModel  string  `json:"selected_model"`
	FallbackModel  *string `json:"fallback_model"`
	CreatedAt      string  `json:"created_at"`
	Traceparent    string  `json:"traceparent,omitempty"`
}

type apiError struct {
	StatusCode int
	Message    string
}

func (e *apiError) Error() string {
	return e.Message
}

func main() {
	loadFirstAvailableEnvFiles(
		".env",
		"../../.env",
		"../../../.env",
	)

	logger := slog.New(slog.NewJSONHandler(os.Stdout, nil))

	cfg, err := loadConfig()
	if err != nil {
		logger.Error("config error", "error", err)
		os.Exit(1)
	}

	ctx := context.Background()
	db, err := pgxpool.New(ctx, cfg.databaseURL)
	if err != nil {
		logger.Error("failed to connect postgres", "error", err)
		os.Exit(1)
	}
	defer db.Close()

	pingCtx, pingCancel := context.WithTimeout(ctx, 5*time.Second)
	defer pingCancel()
	if err := db.Ping(pingCtx); err != nil {
		logger.Error("postgres ping failed", "error", err)
		os.Exit(1)
	}

	redisClient := redis.NewClient(&redis.Options{
		Addr:     cfg.redisAddr,
		Password: cfg.redisPassword,
	})
	defer redisClient.Close()

	redisCtx, redisCancel := context.WithTimeout(ctx, 5*time.Second)
	defer redisCancel()
	if err := redisClient.Ping(redisCtx).Err(); err != nil {
		logger.Error("redis ping failed", "error", err)
		os.Exit(1)
	}

	state := &appState{
		cfg:   cfg,
		db:    db,
		redis: redisClient,
		httpClient: &http.Client{
			Timeout: cfg.routerTimeout,
		},
		routerBreaker: newRouterBreaker(routerBreakerSettings{}),
		logger:        logger,
	}

	r := chi.NewRouter()
	r.Use(middleware.RequestID)
	r.Use(middleware.RealIP)
	r.Use(middleware.Recoverer)
	r.Use(middleware.Timeout(30 * time.Second))

	r.Get("/health", state.health)
	r.Route("/v1", func(r chi.Router) {
		r.Post("/generations", state.createGeneration)
		r.Get("/generations", state.listGenerations)
		r.Get("/generations/status", state.getGenerationStatusSummary)
		r.Get("/generations/{id}", state.getGeneration)
		r.Post("/generations/{id}/feedback", state.submitFeedback)
		r.Post("/routing/recommend", state.recommend)
		r.Post("/routing/feedback", state.routingFeedback)
	})

	addr := ":" + cfg.apiPort
	logger.Info("api-go listening", "addr", addr)
	srv := &http.Server{Addr: addr, Handler: r}
	go func() {
		if err := srv.ListenAndServe(); err != nil && err != http.ErrServerClosed {
			logger.Error("server failed", "error", err)
			os.Exit(1)
		}
	}()

	stop := make(chan os.Signal, 1)
	signal.Notify(stop, os.Interrupt, syscall.SIGTERM)
	<-stop
	logger.Info("api-go shutdown signal received")
	shCtx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	if err := srv.Shutdown(shCtx); err != nil {
		logger.Error("graceful shutdown failed", "error", err)
	}
}

func loadConfig() (config, error) {
	cfg := config{
		apiPort:       getenv("API_PORT", "8080"),
		databaseURL:   strings.TrimSpace(os.Getenv("DATABASE_URL")),
		routerURL:     getenv("ROUTER_URL", defaultRouterURL),
		redisAddr:     getenv("REDIS_ADDR", "localhost:6379"),
		redisPassword: os.Getenv("REDIS_PASSWORD"),
		queueName:     getenv("GENERATION_QUEUE_NAME", defaultQueueName),
	}
	if cfg.databaseURL == "" {
		return config{}, errors.New("DATABASE_URL is required")
	}

	timeoutMS := getenv("ROUTER_TIMEOUT_MS", "5000")
	v, err := strconv.Atoi(timeoutMS)
	if err != nil || v <= 0 {
		cfg.routerTimeout = defaultRouterTimout
	} else {
		cfg.routerTimeout = time.Duration(v) * time.Millisecond
	}

	demoUserID := getenv("DEMO_USER_ID", defaultDemoUserID)
	parsedUserID, err := uuid.Parse(demoUserID)
	if err != nil {
		return config{}, fmt.Errorf("invalid DEMO_USER_ID: %w", err)
	}
	cfg.demoUserID = parsedUserID
	return cfg, nil
}

func (s *appState) health(w http.ResponseWriter, r *http.Request) {
	dbStatus := s.checkDB(r.Context())
	redisStatus := s.checkRedis(r.Context())

	healthy := dbStatus == "ok" && redisStatus == "ok"
	overall := "ok"
	code := http.StatusOK
	if !healthy {
		overall = "degraded"
		code = http.StatusServiceUnavailable
	}
	writeJSON(w, code, map[string]any{
		"status": overall,
		"checks": map[string]string{
			"db":    dbStatus,
			"redis": redisStatus,
		},
	})
}

// checkDB runs SELECT 1 against the pgx pool with a 1s deadline. Never blocks
// the request on a stuck connection — a timeout is reported as "timeout".
func (s *appState) checkDB(parent context.Context) string {
	ctx, cancel := context.WithTimeout(parent, 1*time.Second)
	defer cancel()
	if err := s.db.Ping(ctx); err != nil {
		if errors.Is(err, context.DeadlineExceeded) {
			return "timeout"
		}
		return "error: " + err.Error()
	}
	return "ok"
}

// checkRedis PINGs redis with a 1s deadline.
func (s *appState) checkRedis(parent context.Context) string {
	ctx, cancel := context.WithTimeout(parent, 1*time.Second)
	defer cancel()
	if err := s.redis.Ping(ctx).Err(); err != nil {
		if errors.Is(err, context.DeadlineExceeded) {
			return "timeout"
		}
		return "error: " + err.Error()
	}
	return "ok"
}

func (s *appState) createGeneration(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	var req createGenerationRequest
	if err := decodeJSON(r, &req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid json body")
		return
	}

	if err := validateCreateGenerationRequest(&req); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}

	projectID, err := uuid.Parse(req.ProjectID)
	if err != nil {
		writeError(w, http.StatusBadRequest, "project_id must be a valid uuid")
		return
	}
	if err := s.ensureProjectOwnership(ctx, projectID); err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			writeError(w, http.StatusBadRequest, "project_id not found for user")
			return
		}
		s.logger.Error("project lookup failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	idempotencyKey := strings.TrimSpace(req.IdempotencyKey)
	if idempotencyKey != "" {
		summary, err := s.findGenerationByIdempotencyKey(ctx, s.cfg.demoUserID, idempotencyKey)
		if err == nil {
			writeJSON(w, http.StatusOK, buildCreateResponse(summary))
			return
		}
		if !errors.Is(err, pgx.ErrNoRows) {
			s.logger.Error("idempotency lookup failed", "error", err)
			writeError(w, http.StatusInternalServerError, "internal server error")
			return
		}
	}

	routeResp, err := s.callRouter(ctx, req)
	if err != nil {
		var ae *apiError
		if errors.As(err, &ae) {
			writeError(w, ae.StatusCode, ae.Message)
			return
		}
		s.logger.Error("router call failed", "error", err)
		writeError(w, http.StatusBadGateway, "router request failed")
		return
	}

	traceparent := strings.TrimSpace(r.Header.Get("traceparent"))

	generationID, err := s.insertGeneration(ctx, req, projectID, idempotencyKey, routeResp, traceparent)
	if err != nil {
		if isUniqueViolation(err) && idempotencyKey != "" {
			summary, lookupErr := s.findGenerationByIdempotencyKey(ctx, s.cfg.demoUserID, idempotencyKey)
			if lookupErr == nil {
				writeJSON(w, http.StatusOK, buildCreateResponse(summary))
				return
			}
		}
		s.logger.Error("insert generation failed", "error", err)
		writeError(w, http.StatusInternalServerError, "failed to create generation")
		return
	}

	parsedGenerationID, _ := uuid.Parse(generationID)
	if _, err := s.writeRoutingEvent(ctx, req.Prompt, req.Intent, &parsedGenerationID, routeResp); err != nil {
		s.logger.Warn("routing event write failed; continuing",
			"generation_id", generationID, "error", err)
	}

	if err := s.enqueueGeneration(ctx, generationID, req, routeResp, traceparent); err != nil {
		s.logger.Error("enqueue failed; outbox row retained for worker pump",
			"generation_id", generationID, "error", err)
	}

	writeJSON(w, http.StatusCreated, createGenerationResponse{
		GenerationID:            generationID,
		Status:                  "queued",
		SelectedModel:           routeResp.SelectedModelSlug,
		FallbackModel:           routeResp.FallbackModelSlug,
		EstimatedCostCents:      routeResp.EstimatedCostCents,
		EstimatedLatencySeconds: routeResp.EstimatedLatencySeconds,
		Reason:                  routeResp.Reason,
		PolicyUsed:              routeResp.PolicyUsed,
	})
}

func (s *appState) getGeneration(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	generationID := strings.TrimSpace(chi.URLParam(r, "id"))
	parsedGenerationID, err := uuid.Parse(generationID)
	if err != nil {
		writeError(w, http.StatusBadRequest, "id must be a valid uuid")
		return
	}

	query := `
		SELECT
			g.id::text,
			g.status,
			sm.model_slug,
			fm.model_slug,
			g.estimated_cost_cents,
			g.actual_cost_cents,
			g.estimated_latency_seconds,
			g.latency_ms,
			g.output_url
		FROM generations g
		LEFT JOIN model_registry sm ON sm.id = g.selected_model_id
		LEFT JOIN model_registry fm ON fm.id = g.fallback_model_id
		WHERE g.id = $1
		  AND g.user_id = $2
	`
	var resp getGenerationResponse
	err = s.db.QueryRow(ctx, query, parsedGenerationID, s.cfg.demoUserID).Scan(
		&resp.GenerationID,
		&resp.Status,
		&resp.SelectedModel,
		&resp.FallbackModel,
		&resp.EstimatedCostCents,
		&resp.ActualCostCents,
		&resp.EstimatedLatencySeconds,
		&resp.LatencyMS,
		&resp.OutputURL,
	)
	if errors.Is(err, pgx.ErrNoRows) {
		writeError(w, http.StatusNotFound, "generation not found")
		return
	}
	if err != nil {
		s.logger.Error("fetch generation failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	// Tie-break on id so events written within the same microsecond have a
	// stable order across responses. Without this, two events sharing a
	// created_at can shuffle between requests.
	eventsQuery := `
		SELECT status, created_at
		FROM generation_status_events
		WHERE generation_id = $1
		ORDER BY created_at ASC, id ASC
	`
	rows, err := s.db.Query(ctx, eventsQuery, parsedGenerationID)
	if err != nil {
		s.logger.Error("fetch generation events failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	defer rows.Close()

	resp.Events = make([]generationEvent, 0, 4)
	for rows.Next() {
		var status string
		var createdAt time.Time
		if err := rows.Scan(&status, &createdAt); err != nil {
			s.logger.Error("scan generation event failed", "error", err)
			writeError(w, http.StatusInternalServerError, "internal server error")
			return
		}
		resp.Events = append(resp.Events, generationEvent{
			Status: status,
			At:     createdAt.UTC().Format(time.RFC3339),
		})
	}
	if err := rows.Err(); err != nil {
		s.logger.Error("iterate generation events failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	writeJSON(w, http.StatusOK, resp)
}

func (s *appState) listGenerations(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()

	statusFilter := strings.TrimSpace(r.URL.Query().Get("status"))
	if statusFilter != "" && !isAllowedGenerationStatus(statusFilter) {
		writeError(w, http.StatusBadRequest, "invalid status filter")
		return
	}

	limit := 20
	if rawLimit := strings.TrimSpace(r.URL.Query().Get("limit")); rawLimit != "" {
		parsed, err := strconv.Atoi(rawLimit)
		if err != nil || parsed <= 0 || parsed > 100 {
			writeError(w, http.StatusBadRequest, "limit must be an integer between 1 and 100")
			return
		}
		limit = parsed
	}

	var (
		rows pgx.Rows
		err  error
	)
	baseQuery := `
		SELECT
			g.id::text,
			g.status,
			sm.model_slug,
			fm.model_slug,
			g.estimated_cost_cents,
			g.actual_cost_cents,
			g.estimated_latency_seconds,
			g.latency_ms,
			g.output_url,
			g.retry_count,
			g.created_at,
			g.completed_at
		FROM generations g
		LEFT JOIN model_registry sm ON sm.id = g.selected_model_id
		LEFT JOIN model_registry fm ON fm.id = g.fallback_model_id
		WHERE g.user_id = $1
	`
	if statusFilter == "" {
		rows, err = s.db.Query(ctx, baseQuery+` ORDER BY g.created_at DESC LIMIT $2`, s.cfg.demoUserID, limit)
	} else {
		rows, err = s.db.Query(ctx, baseQuery+` AND g.status = $2 ORDER BY g.created_at DESC LIMIT $3`, s.cfg.demoUserID, statusFilter, limit)
	}
	if err != nil {
		s.logger.Error("list generations failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	defer rows.Close()

	items := make([]generationListItem, 0, limit)
	for rows.Next() {
		var (
			item        generationListItem
			createdAt   time.Time
			completedAt *time.Time
		)
		if err := rows.Scan(
			&item.GenerationID,
			&item.Status,
			&item.SelectedModel,
			&item.FallbackModel,
			&item.EstimatedCostCents,
			&item.ActualCostCents,
			&item.EstimatedLatencySeconds,
			&item.LatencyMS,
			&item.OutputURL,
			&item.RetryCount,
			&createdAt,
			&completedAt,
		); err != nil {
			s.logger.Error("scan generation list row failed", "error", err)
			writeError(w, http.StatusInternalServerError, "internal server error")
			return
		}
		item.CreatedAt = createdAt.UTC().Format(time.RFC3339)
		if completedAt != nil {
			v := completedAt.UTC().Format(time.RFC3339)
			item.CompletedAt = &v
		}
		items = append(items, item)
	}
	if err := rows.Err(); err != nil {
		s.logger.Error("iterate generation list rows failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	writeJSON(w, http.StatusOK, listGenerationsResponse{Items: items})
}

func (s *appState) getGenerationStatusSummary(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()

	rows, err := s.db.Query(
		ctx,
		`
		SELECT status, COUNT(*)
		FROM generations
		WHERE user_id = $1
		GROUP BY status
		ORDER BY status
		`,
		s.cfg.demoUserID,
	)
	if err != nil {
		s.logger.Error("generation status summary failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}
	defer rows.Close()

	items := make([]generationStatusSummaryItem, 0, 8)
	for rows.Next() {
		var item generationStatusSummaryItem
		if err := rows.Scan(&item.Status, &item.Count); err != nil {
			s.logger.Error("scan generation status summary row failed", "error", err)
			writeError(w, http.StatusInternalServerError, "internal server error")
			return
		}
		items = append(items, item)
	}
	if err := rows.Err(); err != nil {
		s.logger.Error("iterate generation status summary rows failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	writeJSON(w, http.StatusOK, generationStatusSummaryResponse{Items: items})
}

func (s *appState) submitFeedback(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	generationID := strings.TrimSpace(chi.URLParam(r, "id"))
	parsedGenerationID, err := uuid.Parse(generationID)
	if err != nil {
		writeError(w, http.StatusBadRequest, "id must be a valid uuid")
		return
	}

	var req feedbackRequest
	if err := decodeJSON(r, &req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid json body")
		return
	}
	if err := validateFeedbackRequest(&req); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}

	const existsQuery = `
		SELECT 1
		FROM generations
		WHERE id = $1
		  AND user_id = $2
	`
	var exists int
	err = s.db.QueryRow(ctx, existsQuery, parsedGenerationID, s.cfg.demoUserID).Scan(&exists)
	if errors.Is(err, pgx.ErrNoRows) {
		writeError(w, http.StatusNotFound, "generation not found")
		return
	}
	if err != nil {
		s.logger.Error("feedback generation lookup failed", "error", err)
		writeError(w, http.StatusInternalServerError, "internal server error")
		return
	}

	insertQuery := `
		INSERT INTO generation_feedback (
			generation_id,
			user_id,
			visual_quality_score,
			prompt_following_score,
			motion_score,
			usefulness_score,
			would_use_again,
			text_feedback
		)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
		ON CONFLICT (generation_id, user_id) DO UPDATE SET
			visual_quality_score = EXCLUDED.visual_quality_score,
			prompt_following_score = EXCLUDED.prompt_following_score,
			motion_score = EXCLUDED.motion_score,
			usefulness_score = EXCLUDED.usefulness_score,
			would_use_again = EXCLUDED.would_use_again,
			text_feedback = EXCLUDED.text_feedback
	`
	_, err = s.db.Exec(
		ctx,
		insertQuery,
		parsedGenerationID,
		s.cfg.demoUserID,
		req.VisualQualityScore,
		req.PromptFollowingScore,
		req.MotionScore,
		req.UsefulnessScore,
		req.WouldUseAgain,
		nullableString(strings.TrimSpace(req.TextFeedback)),
	)
	if err != nil {
		s.logger.Error("insert feedback failed", "error", err)
		writeError(w, http.StatusInternalServerError, "failed to save feedback")
		return
	}

	writeJSON(w, http.StatusOK, map[string]string{"status": "ok"})
}

func (s *appState) callRouter(ctx context.Context, req createGenerationRequest) (routerResponse, error) {
	return s.callRouterWithRequest(ctx, routerRequest{
		Prompt:           req.Prompt,
		Intent:           req.Intent,
		Priority:         req.Priority,
		DurationSeconds:  req.DurationSeconds,
		AspectRatio:      req.AspectRatio,
		BudgetLimitCents: req.BudgetLimitCents,
		InputType:        "text",
	})
}

func (s *appState) callRouterWithRequest(ctx context.Context, rr routerRequest) (routerResponse, error) {
	if s.routerBreaker != nil && !s.routerBreaker.allow() {
		s.logger.Warn("router circuit breaker open; failing fast")
		return routerResponse{}, &apiError{
			StatusCode: http.StatusServiceUnavailable,
			Message:    "router temporarily unavailable",
		}
	}

	body, err := json.Marshal(rr)
	if err != nil {
		return routerResponse{}, err
	}

	var lastErr error
	for attempt := 0; attempt <= maxRouterRetries; attempt++ {
		if attempt > 0 {
			select {
			case <-time.After(routerRetryBackoff(attempt)):
			case <-ctx.Done():
				return routerResponse{}, ctx.Err()
			}
		}

		resp, retryable, err := s.attemptRouterCall(ctx, body)
		if err == nil {
			if strings.TrimSpace(resp.PolicyUsed) == "" {
				resp.PolicyUsed = rr.Priority
			}
			if s.routerBreaker != nil {
				s.routerBreaker.record(true)
			}
			return resp, nil
		}
		lastErr = err
		if !retryable {
			// 4xx and other caller-side errors. Don't feed the breaker
			// and don't retry — propagate directly.
			return routerResponse{}, err
		}
		if s.routerBreaker != nil {
			s.routerBreaker.record(false)
		}
		s.logger.Warn("router call failed; will retry if attempts remain",
			"attempt", attempt+1,
			"error", err,
		)
	}

	if ae, ok := lastErr.(*apiError); ok {
		return routerResponse{}, ae
	}
	return routerResponse{}, &apiError{
		StatusCode: http.StatusBadGateway,
		Message:    "router request failed after retries",
	}
}

// attemptRouterCall performs a single HTTP attempt against the router.
// Returns retryable=true for transport errors and 5xx; retryable=false
// for 4xx and post-success decoding errors. Callers should consult the
// circuit breaker BEFORE calling this and feed retryable failures back
// into the breaker.
func (s *appState) attemptRouterCall(ctx context.Context, body []byte) (routerResponse, bool, error) {
	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, strings.TrimRight(s.cfg.routerURL, "/")+"/route", bytes.NewReader(body))
	if err != nil {
		return routerResponse{}, false, err
	}
	httpReq.Header.Set("Content-Type", "application/json")

	resp, err := s.httpClient.Do(httpReq)
	if err != nil {
		return routerResponse{}, true, err
	}
	defer resp.Body.Close()

	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		msg := "router returned an error"
		var errBody map[string]any
		if decodeErr := json.NewDecoder(resp.Body).Decode(&errBody); decodeErr == nil {
			if raw, ok := errBody["error"].(string); ok && strings.TrimSpace(raw) != "" {
				msg = raw
			}
		}
		retryable := resp.StatusCode >= 500
		status := http.StatusBadGateway
		if resp.StatusCode == http.StatusBadRequest || resp.StatusCode == http.StatusUnprocessableEntity {
			status = resp.StatusCode
		}
		return routerResponse{}, retryable, &apiError{StatusCode: status, Message: msg}
	}

	var routeResp routerResponse
	if err := json.NewDecoder(resp.Body).Decode(&routeResp); err != nil {
		return routerResponse{}, false, err
	}

	if _, err := uuid.Parse(routeResp.SelectedModelID); err != nil {
		return routerResponse{}, false, &apiError{StatusCode: http.StatusBadGateway, Message: "router returned invalid selected_model_id"}
	}
	if routeResp.FallbackModelID != nil {
		if _, err := uuid.Parse(*routeResp.FallbackModelID); err != nil {
			return routerResponse{}, false, &apiError{StatusCode: http.StatusBadGateway, Message: "router returned invalid fallback_model_id"}
		}
	}
	return routeResp, false, nil
}

func (s *appState) queueJobBytes(generationID string, req createGenerationRequest, routeResp routerResponse, traceparent string) ([]byte, error) {
	payload := jobPayload{
		GenerationID:   generationID,
		UserID:         s.cfg.demoUserID.String(),
		ProjectID:      req.ProjectID,
		Prompt:         req.Prompt,
		Intent:         req.Intent,
		Priority:       req.Priority,
		DurationSecond: req.DurationSeconds,
		AspectRatio:    req.AspectRatio,
		SelectedModel:  routeResp.SelectedModelSlug,
		FallbackModel:  routeResp.FallbackModelSlug,
		CreatedAt:      time.Now().UTC().Format(time.RFC3339),
	}
	if traceparent != "" {
		payload.Traceparent = traceparent
	}
	return json.Marshal(payload)
}

func (s *appState) insertGeneration(
	ctx context.Context,
	req createGenerationRequest,
	projectID uuid.UUID,
	idempotencyKey string,
	routeResp routerResponse,
	traceparent string,
) (string, error) {
	selectedModelID, err := uuid.Parse(routeResp.SelectedModelID)
	if err != nil {
		return "", fmt.Errorf("invalid selected model id: %w", err)
	}
	var fallbackModelID any
	if routeResp.FallbackModelID != nil {
		parsedFallbackID, err := uuid.Parse(*routeResp.FallbackModelID)
		if err != nil {
			return "", fmt.Errorf("invalid fallback model id: %w", err)
		}
		fallbackModelID = parsedFallbackID
	}

	tx, err := s.db.Begin(ctx)
	if err != nil {
		return "", err
	}
	defer tx.Rollback(ctx)

	insertGenerationSQL := `
		INSERT INTO generations (
			user_id,
			project_id,
			prompt,
			intent,
			priority,
			duration_seconds,
			aspect_ratio,
			budget_limit_cents,
			selected_model_id,
			fallback_model_id,
			status,
			estimated_cost_cents,
			estimated_latency_seconds,
			idempotency_key
		)
			VALUES (
				$1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'queued', $11, $12, $13
			)
			RETURNING id
		`
	var generationID uuid.UUID
	if err := tx.QueryRow(
		ctx,
		insertGenerationSQL,
		s.cfg.demoUserID,
		projectID,
		req.Prompt,
		req.Intent,
		req.Priority,
		req.DurationSeconds,
		req.AspectRatio,
		req.BudgetLimitCents,
		selectedModelID,
		fallbackModelID,
		routeResp.EstimatedCostCents,
		routeResp.EstimatedLatencySeconds,
		nullableString(idempotencyKey),
	).Scan(&generationID); err != nil {
		return "", err
	}

	_, err = tx.Exec(
		ctx,
		`INSERT INTO generation_status_events (generation_id, status, message) VALUES ($1, 'queued', $2)`,
		generationID,
		msgGenerationQueued,
	)
	if err != nil {
		return "", err
	}

	candidatesJSON, err := json.Marshal(routeResp.Candidates)
	if err != nil {
		return "", err
	}
	weightsJSON, err := json.Marshal(routeResp.Weights)
	if err != nil {
		return "", err
	}

	insertDecisionSQL := `
		INSERT INTO routing_decisions (
			generation_id,
			user_id,
			prompt,
			intent,
			priority,
			policy_used,
			duration_seconds,
			aspect_ratio,
			budget_limit_cents,
			selected_model_id,
			fallback_model_id,
			decision_version,
			reason,
			estimated_cost_cents,
			estimated_latency_seconds,
			candidates,
			weights
		)
		VALUES (
			$1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17
		)
	`
	_, err = tx.Exec(
		ctx,
		insertDecisionSQL,
		generationID,
		s.cfg.demoUserID,
		req.Prompt,
		req.Intent,
		req.Priority,
		routeResp.PolicyUsed,
		req.DurationSeconds,
		req.AspectRatio,
		req.BudgetLimitCents,
		selectedModelID,
		fallbackModelID,
		routeResp.DecisionVersion,
		routeResp.Reason,
		routeResp.EstimatedCostCents,
		routeResp.EstimatedLatencySeconds,
		candidatesJSON,
		weightsJSON,
	)
	if err != nil {
		return "", err
	}

	payloadBytes, err := s.queueJobBytes(generationID.String(), req, routeResp, traceparent)
	if err != nil {
		return "", err
	}
	_, err = tx.Exec(
		ctx,
		`INSERT INTO generation_outbox (generation_id, payload) VALUES ($1, $2::jsonb)`,
		generationID,
		payloadBytes,
	)
	if err != nil {
		return "", err
	}

	if err := tx.Commit(ctx); err != nil {
		return "", err
	}
	return generationID.String(), nil
}

type routingEventParams struct {
	requestID           string
	generationID        any // uuid.UUID or nil (NULL when no generation)
	userID              uuid.UUID
	prompt              string
	useCase             string
	candidateModels     []byte
	chosenModel         string
	chosenProvider      string
	chosenRoute         string
	scoringBreakdown    []byte
	adaptiveMetadata    []byte
	operatorExplanation string
}

func buildRoutingEventParams(prompt, useCase string, generationID *uuid.UUID, userID uuid.UUID, routeResp routerResponse) routingEventParams {
	var genID any
	if generationID != nil {
		genID = *generationID
	}
	p := routingEventParams{
		requestID:    uuid.New().String(),
		generationID: genID,
		userID:       userID,
		prompt:       prompt,
		useCase:      useCase,
		chosenModel:  routeResp.SelectedModelSlug,
		chosenRoute:  routeResp.PolicyUsed,
	}

	// Derive provider and route from bandit arm selection when available.
	if ar := routeResp.Adaptive; ar != nil && ar.BanditMetadata != nil {
		idx := ar.BanditMetadata.ArmIndex
		if idx >= 0 && idx < len(ar.CandidateScores) {
			p.chosenProvider = ar.CandidateScores[idx].Provider
			p.chosenRoute = ar.CandidateScores[idx].RouteClass
		}
	}
	// Fallback: first segment of the model slug.
	if p.chosenProvider == "" {
		parts := strings.SplitN(routeResp.SelectedModelSlug, "_", 2)
		p.chosenProvider = parts[0]
	}

	if b, err := json.Marshal(routeResp.Candidates); err == nil {
		p.candidateModels = b
	} else {
		p.candidateModels = []byte("[]")
	}

	if b, err := json.Marshal(map[string]any{"weights": routeResp.Weights, "candidates": routeResp.Candidates}); err == nil {
		p.scoringBreakdown = b
	} else {
		p.scoringBreakdown = []byte("{}")
	}

	if ar := routeResp.Adaptive; ar != nil && ar.BanditMetadata != nil {
		if b, err := json.Marshal(ar.BanditMetadata); err == nil {
			p.adaptiveMetadata = b
		}
	}
	if p.adaptiveMetadata == nil {
		p.adaptiveMetadata = []byte("{}")
	}

	if ar := routeResp.Adaptive; ar != nil && ar.OperatorExplanation != nil {
		if b, err := json.Marshal(ar.OperatorExplanation); err == nil {
			p.operatorExplanation = string(b)
		}
	}

	return p
}

func (s *appState) writeRoutingEvent(ctx context.Context, prompt, useCase string, generationID *uuid.UUID, routeResp routerResponse) (string, error) {
	p := buildRoutingEventParams(prompt, useCase, generationID, s.cfg.demoUserID, routeResp)
	_, err := s.db.Exec(ctx, `
		INSERT INTO routing_events (
			request_id, generation_id, user_id, prompt, use_case,
			candidate_models, chosen_model, chosen_provider, chosen_route,
			scoring_breakdown, adaptive_metadata, operator_explanation
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
		ON CONFLICT (request_id) DO NOTHING
	`,
		p.requestID, p.generationID, p.userID, p.prompt, nullableString(p.useCase),
		p.candidateModels, nullableString(p.chosenModel), nullableString(p.chosenProvider),
		nullableString(p.chosenRoute), p.scoringBreakdown, p.adaptiveMetadata,
		nullableString(p.operatorExplanation),
	)
	return p.requestID, err
}

func (s *appState) enqueueGeneration(ctx context.Context, generationID string, req createGenerationRequest, routeResp routerResponse, traceparent string) error {
	data, err := s.queueJobBytes(generationID, req, routeResp, traceparent)
	if err != nil {
		return err
	}

	if err := s.redis.RPush(ctx, s.cfg.queueName, data).Err(); err != nil {
		return err
	}

	parsedGenerationID, err := uuid.Parse(generationID)
	if err != nil {
		return err
	}
	_, err = s.db.Exec(ctx, `UPDATE generation_outbox SET enqueued_at = now() WHERE generation_id = $1`, parsedGenerationID)
	return err
}

func (s *appState) markGenerationFailed(ctx context.Context, generationID, message string) error {
	parsedGenerationID, err := uuid.Parse(generationID)
	if err != nil {
		return err
	}

	tx, err := s.db.Begin(ctx)
	if err != nil {
		return err
	}
	defer tx.Rollback(ctx)

	_, err = tx.Exec(
		ctx,
		`UPDATE generations SET status = 'failed', error_message = $2, completed_at = now() WHERE id = $1`,
		parsedGenerationID,
		message,
	)
	if err != nil {
		return err
	}
	_, err = tx.Exec(
		ctx,
		`INSERT INTO generation_status_events (generation_id, status, message) VALUES ($1, 'failed', $2)`,
		parsedGenerationID,
		message,
	)
	if err != nil {
		return err
	}

	return tx.Commit(ctx)
}

func (s *appState) findGenerationByIdempotencyKey(ctx context.Context, userID uuid.UUID, idempotencyKey string) (generationSummary, error) {
	query := `
		SELECT
			g.id::text,
			g.status,
			sm.model_slug,
			fm.model_slug,
			g.estimated_cost_cents,
			g.estimated_latency_seconds,
			COALESCE(rd.reason, ''),
			COALESCE(rd.policy_used, g.priority, '')
		FROM generations g
		LEFT JOIN model_registry sm ON sm.id = g.selected_model_id
		LEFT JOIN model_registry fm ON fm.id = g.fallback_model_id
		LEFT JOIN routing_decisions rd ON rd.generation_id = g.id
		WHERE g.user_id = $1
		  AND g.idempotency_key = $2
		ORDER BY rd.created_at DESC NULLS LAST
		LIMIT 1
	`
	var summary generationSummary
	err := s.db.QueryRow(ctx, query, userID, idempotencyKey).Scan(
		&summary.GenerationID,
		&summary.Status,
		&summary.SelectedModel,
		&summary.FallbackModel,
		&summary.EstimatedCostCents,
		&summary.EstimatedLatencySeconds,
		&summary.Reason,
		&summary.PolicyUsed,
	)
	return summary, err
}

func (s *appState) ensureProjectOwnership(ctx context.Context, projectID uuid.UUID) error {
	const query = `
		SELECT 1
		FROM projects
		WHERE id = $1
		  AND user_id = $2
	`
	var exists int
	return s.db.QueryRow(ctx, query, projectID, s.cfg.demoUserID).Scan(&exists)
}

func buildCreateResponse(summary generationSummary) createGenerationResponse {
	selected := ""
	if summary.SelectedModel != nil {
		selected = *summary.SelectedModel
	}
	return createGenerationResponse{
		GenerationID:            summary.GenerationID,
		Status:                  summary.Status,
		SelectedModel:           selected,
		FallbackModel:           summary.FallbackModel,
		EstimatedCostCents:      intOrZero(summary.EstimatedCostCents),
		EstimatedLatencySeconds: intOrZero(summary.EstimatedLatencySeconds),
		Reason:                  summary.Reason,
		PolicyUsed:              summary.PolicyUsed,
	}
}

func validateRecommendRequest(req *recommendRequest) error {
	if strings.TrimSpace(req.Prompt) == "" {
		return errors.New("prompt is required")
	}
	if len(req.Prompt) > maxPromptLength {
		return fmt.Errorf("prompt exceeds max length (%d characters)", maxPromptLength)
	}
	if strings.TrimSpace(req.UseCase) == "" {
		return errors.New("use_case is required")
	}
	if req.DurationSeconds <= 0 {
		return errors.New("duration_seconds must be positive")
	}
	if req.DurationSeconds > 30 {
		return errors.New("duration_seconds exceeds max supported limit (30)")
	}
	if strings.TrimSpace(req.AspectRatio) == "" {
		return errors.New("aspect_ratio is required")
	}
	if strings.TrimSpace(req.InputType) == "" {
		return errors.New("input_type is required")
	}
	if req.BudgetLimitCents != nil && *req.BudgetLimitCents < 0 {
		return errors.New("budget_limit_cents must be non-negative")
	}
	return nil
}

func buildRecommendResponse(routeResp routerResponse) recommendResponse {
	resp := recommendResponse{
		ChosenModel:             routeResp.SelectedModelSlug,
		FallbackModel:           routeResp.FallbackModelSlug,
		EstimatedCostCents:      routeResp.EstimatedCostCents,
		EstimatedLatencySeconds: routeResp.EstimatedLatencySeconds,
		Reason:                  routeResp.Reason,
		PolicyUsed:              routeResp.PolicyUsed,
		CandidateScores:         []candidateScore{},
	}

	// Slug-based fallbacks; overridden below when adaptive data is present.
	parts := strings.SplitN(routeResp.SelectedModelSlug, "_", 2)
	resp.Provider = parts[0]
	resp.RouteType = routeResp.PolicyUsed

	if ar := routeResp.Adaptive; ar != nil {
		if ar.BanditMetadata != nil {
			idx := ar.BanditMetadata.ArmIndex
			if idx >= 0 && idx < len(ar.CandidateScores) {
				resp.Provider = ar.CandidateScores[idx].Provider
				resp.RouteType = ar.CandidateScores[idx].RouteClass
			}
		}
		if ar.CandidateScores != nil {
			resp.CandidateScores = ar.CandidateScores
		}
		resp.OperatorExplanation = ar.OperatorExplanation
		if ar.BanditMetadata != nil || ar.RewardPrediction != nil || ar.DriftMetrics != nil {
			resp.AdaptiveMetadata = &recommendAdaptiveMeta{
				Selection:        ar.BanditMetadata,
				RewardPrediction: ar.RewardPrediction,
				Drift:            ar.DriftMetrics,
			}
		}
	}
	return resp
}

func (s *appState) recommend(w http.ResponseWriter, r *http.Request) {
	ctx := r.Context()
	var req recommendRequest
	if err := decodeJSON(r, &req); err != nil {
		writeError(w, http.StatusBadRequest, "invalid json body")
		return
	}
	if err := validateRecommendRequest(&req); err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	if strings.TrimSpace(req.Priority) == "" {
		req.Priority = "balanced"
	}

	routeResp, err := s.callRouterWithRequest(ctx, routerRequest{
		Prompt:           req.Prompt,
		Intent:           req.UseCase,
		Priority:         req.Priority,
		DurationSeconds:  req.DurationSeconds,
		AspectRatio:      req.AspectRatio,
		BudgetLimitCents: req.BudgetLimitCents,
		InputType:        req.InputType,
	})
	if err != nil {
		var ae *apiError
		if errors.As(err, &ae) {
			writeError(w, ae.StatusCode, ae.Message)
			return
		}
		s.logger.Error("router call failed", "error", err)
		writeError(w, http.StatusBadGateway, "router request failed")
		return
	}

	requestID, err := s.writeRoutingEvent(ctx, req.Prompt, req.UseCase, nil, routeResp)
	if err != nil {
		s.logger.Warn("routing event write failed; continuing", "error", err)
	}

	resp := buildRecommendResponse(routeResp)
	resp.RequestID = requestID
	writeJSON(w, http.StatusOK, resp)
}

func validateCreateGenerationRequest(req *createGenerationRequest) error {
	if strings.TrimSpace(req.ProjectID) == "" {
		return errors.New("project_id is required")
	}
	if strings.TrimSpace(req.Prompt) == "" {
		return errors.New("prompt is required")
	}
	if len(req.Prompt) > maxPromptLength {
		return fmt.Errorf("prompt exceeds max length (%d characters)", maxPromptLength)
	}
	if strings.TrimSpace(req.Intent) == "" {
		return errors.New("intent is required")
	}
	if strings.TrimSpace(req.Priority) == "" {
		return errors.New("priority is required")
	}
	if req.DurationSeconds <= 0 {
		return errors.New("duration_seconds must be positive")
	}
	if req.DurationSeconds > 30 {
		return errors.New("duration_seconds exceeds max supported limit (30)")
	}
	if strings.TrimSpace(req.AspectRatio) == "" {
		return errors.New("aspect_ratio is required")
	}
	if req.BudgetLimitCents != nil && *req.BudgetLimitCents < 0 {
		return errors.New("budget_limit_cents must be non-negative")
	}
	if req.IdempotencyKey != "" {
		if strings.TrimSpace(req.IdempotencyKey) == "" {
			return errors.New("idempotency_key must not be whitespace-only")
		}
		if len(req.IdempotencyKey) > maxIdempotencyKeyLength {
			return fmt.Errorf("idempotency_key must be at most %d characters", maxIdempotencyKeyLength)
		}
	}
	return nil
}

func validateFeedbackRequest(req *feedbackRequest) error {
	if !inRange(req.VisualQualityScore, 1, 5) {
		return errors.New("visual_quality_score must be between 1 and 5")
	}
	if !inRange(req.PromptFollowingScore, 1, 5) {
		return errors.New("prompt_following_score must be between 1 and 5")
	}
	if !inRange(req.MotionScore, 1, 5) {
		return errors.New("motion_score must be between 1 and 5")
	}
	if !inRange(req.UsefulnessScore, 1, 5) {
		return errors.New("usefulness_score must be between 1 and 5")
	}
	if len(req.TextFeedback) > maxTextFeedbackLength {
		return fmt.Errorf("text_feedback exceeds max length (%d characters)", maxTextFeedbackLength)
	}
	return nil
}

func decodeJSON(r *http.Request, out any) error {
	body, err := io.ReadAll(io.LimitReader(r.Body, 1<<20))
	if err != nil {
		return err
	}
	if len(strings.TrimSpace(string(body))) == 0 {
		return errors.New("empty body")
	}
	dec := json.NewDecoder(bytes.NewReader(body))
	dec.DisallowUnknownFields()
	if err := dec.Decode(out); err != nil {
		return err
	}
	if err := dec.Decode(&struct{}{}); !errors.Is(err, io.EOF) {
		return errors.New("multiple json values")
	}
	return nil
}

func writeJSON(w http.ResponseWriter, statusCode int, payload any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(statusCode)
	_ = json.NewEncoder(w).Encode(payload)
}

func writeError(w http.ResponseWriter, statusCode int, message string) {
	writeJSON(w, statusCode, map[string]string{"error": message})
}

func intOrZero(v *int) int {
	if v == nil {
		return 0
	}
	return *v
}

func inRange(v, min, max int) bool {
	return v >= min && v <= max
}

func isUniqueViolation(err error) bool {
	var pgErr *pgconn.PgError
	if errors.As(err, &pgErr) {
		return pgErr.Code == "23505"
	}
	return false
}

func nullableString(v string) any {
	if strings.TrimSpace(v) == "" {
		return nil
	}
	return v
}

func getenv(key, fallback string) string {
	if v := strings.TrimSpace(os.Getenv(key)); v != "" {
		return v
	}
	return fallback
}

func loadFirstAvailableEnvFiles(paths ...string) {
	for _, path := range paths {
		_ = godotenv.Overload(path)
	}
}

func isAllowedGenerationStatus(v string) bool {
	switch v {
	case "queued", "running", "succeeded", "failed":
		return true
	default:
		return false
	}
}
