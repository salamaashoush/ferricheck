resource "ferricheck_audit_destination" "archive" {
  name          = "Archive"
  kind          = "s3"
  bucket        = "acme-audit"
  prefix        = "ferricheck/"
  region        = "eu-west-1"
  access_key_id = var.audit_access_key_id
  secret        = var.audit_secret_access_key
}

resource "ferricheck_audit_destination" "siem" {
  name   = "SIEM"
  kind   = "splunk"
  url    = "https://splunk.example.com:8088"
  index  = "audit"
  secret = var.splunk_hec_token
}
