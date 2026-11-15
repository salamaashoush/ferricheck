data "ferricheck_location" "office" {
  slug = "office"
}

resource "ferricheck_check" "health" {
  project          = "web"
  name             = "API health"
  kind             = "http"
  config           = jsonencode({ url = "https://api.example.com/health" })
  interval_seconds = 60
  locations        = [data.ferricheck_location.office.id]
  tags             = ["api"]
  severity         = "critical"
}
