variable "slack_webhook" {
  type      = string
  sensitive = true
}

resource "ferricheck_channel" "ops" {
  name   = "Ops"
  config = jsonencode({ kind = "slack", webhookUrl = var.slack_webhook })
}
