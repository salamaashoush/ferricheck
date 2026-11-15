resource "ferricheck_maintenance_window" "deploys" {
  project    = "web"
  name       = "Weekly deploy"
  starts_at  = "2030-01-02T22:00:00Z"
  ends_at    = "2030-01-02T23:00:00Z"
  recurrence = "weekly"
  timezone   = "Europe/Berlin"
  tags       = ["api"]
}
