resource "ferricheck_change_event_source" "github" {
  project         = "web"
  name            = "GitHub Deployments"
  source_provider = "github"
  environment     = "production"
}
