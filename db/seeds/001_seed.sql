INSERT INTO users (id, email, name)
VALUES ('11111111-1111-1111-1111-111111111111', 'demo@glacier.ai', 'Demo User')
ON CONFLICT (email) DO NOTHING;

INSERT INTO projects (id, user_id, name)
VALUES (
  '22222222-2222-2222-2222-222222222222',
  '11111111-1111-1111-1111-111111111111',
  'Default Project'
)
ON CONFLICT DO NOTHING;

INSERT INTO routing_policies (
  priority,
  quality_weight,
  cost_weight,
  latency_weight,
  use_case_weight,
  reliability_weight,
  reliability_floor
)
VALUES
  ('balanced', 0.40, 0.25, 0.20, 0.10, 0.05, 0.75),
  ('cheapest', 0.10, 0.60, 0.15, 0.10, 0.05, 0.75),
  ('fastest', 0.15, 0.15, 0.55, 0.10, 0.05, 0.75),
  ('highest_quality', 0.65, 0.05, 0.10, 0.15, 0.05, 0.80)
ON CONFLICT (priority) DO NOTHING;

INSERT INTO model_registry (
  id,
  provider,
  model_name,
  model_slug,
  input_types,
  output_type,
  best_for,
  aspect_ratios,
  max_duration_seconds,
  avg_latency_seconds,
  avg_cost_cents,
  quality_score,
  reliability_score,
  is_active
)
VALUES
  (
    '33333333-3333-3333-3333-333333333331',
    'fal',
    'Kling Video 1',
    'fal_kling_video',
    ARRAY['text', 'image'],
    'video',
    ARRAY['product_ad', 'cinematic', 'social_reel'],
    ARRAY['16:9', '9:16', '1:1'],
    10,
    90,
    72,
    8.7,
    0.94,
    true
  ),
  (
    '33333333-3333-3333-3333-333333333332',
    'replicate',
    'Veo Lite',
    'replicate_veo_lite',
    ARRAY['text'],
    'video',
    ARRAY['cinematic', 'stock_footage', 'social_reel'],
    ARRAY['16:9', '9:16'],
    8,
    125,
    98,
    9.1,
    0.90,
    true
  ),
  (
    '33333333-3333-3333-3333-333333333333',
    'runpod',
    'Wan Worker Budget',
    'runpod_wan_budget',
    ARRAY['text'],
    'video',
    ARRAY['social_reel', 'animation', 'cheap_bulk'],
    ARRAY['16:9', '9:16', '1:1'],
    12,
    165,
    41,
    7.4,
    0.86,
    true
  ),
  (
    '33333333-3333-3333-3333-333333333334',
    'fal',
    'Fast Reel Gen',
    'fal_fast_reel',
    ARRAY['text'],
    'video',
    ARRAY['social_reel', 'product_ad'],
    ARRAY['9:16', '1:1'],
    6,
    60,
    79,
    8.0,
    0.88,
    true
  ),
  (
    '33333333-3333-3333-3333-333333333335',
    'replicate',
    'Animatrix Stylized',
    'replicate_animatrix',
    ARRAY['text', 'image'],
    'video',
    ARRAY['animation', 'stylized'],
    ARRAY['16:9', '1:1'],
    8,
    110,
    65,
    8.3,
    0.82,
    true
  )
ON CONFLICT (model_slug) DO NOTHING;
