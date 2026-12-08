resource "ferricheck_slo" "api_availability" {
  project            = "web"
  name               = "API Availability"
  description        = "99.9% rolling availability for core API endpoints"
  sli_kind           = "availability"
  target_pct         = 99.9
  window_days        = 30
  min_runs_for_alert = 10
  check_ids          = [ferricheck_check.health.id]
}
