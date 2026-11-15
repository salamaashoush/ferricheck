resource "ferricheck_status_page_component" "api" {
  status_page_id = ferricheck_status_page.public.id
  name           = "API"
  group_name     = "Platform"
  check_ids      = [ferricheck_check.health.id]
  automation = {
    mode             = "draft"
    impact           = "partial_outage"
    cooldown_minutes = 30
    first_message    = "We are looking into errors from the API."
    last_message     = "The API is answering normally again."
    notify           = true
  }
}
