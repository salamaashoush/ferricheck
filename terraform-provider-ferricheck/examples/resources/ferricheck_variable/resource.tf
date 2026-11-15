resource "ferricheck_variable" "base_url" {
  project        = "web"
  environment_id = ferricheck_environment.staging.id
  name           = "BASE_URL"
  kind           = "plain"
  value          = "https://staging.example.com"
}

variable "shop_password" {
  type      = string
  sensitive = true
  ephemeral = true
}

# The value is write-only: Terraform never keeps it in state. Bump the
# version to send a new one.
resource "ferricheck_variable" "password" {
  project          = "web"
  name             = "SHOP_PASSWORD"
  kind             = "secret"
  value_wo         = var.shop_password
  value_wo_version = 1
}
