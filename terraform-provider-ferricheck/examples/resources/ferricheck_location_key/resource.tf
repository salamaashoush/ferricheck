resource "ferricheck_location_key" "rack" {
  location_id = ferricheck_location.office.id
  name        = "rack 1"
}

output "runner_key" {
  value     = ferricheck_location_key.rack.token
  sensitive = true
}
