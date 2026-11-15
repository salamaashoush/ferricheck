resource "ferricheck_alert_route" "payments" {
  channel_id = ferricheck_channel.ops.id
  tags       = ["payments"]
  severities = ["critical", "major"]
}

resource "ferricheck_alert_route" "web" {
  project    = "web"
  channel_id = ferricheck_channel.ops.id
}
