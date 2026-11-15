resource "ferricheck_location" "office" {
  name                  = "Office"
  region                = "eu-west"
  isolation             = "sandbox"
  offline_alert_minutes = 10
}
