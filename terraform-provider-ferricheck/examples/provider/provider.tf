terraform {
  required_providers {
    ferricheck = {
      source = "salamaashoush/ferricheck"
    }
  }
}

# url, api_key and org default to FERRICHECK_URL, FERRICHECK_API_KEY and
# FERRICHECK_ORG.
provider "ferricheck" {
  url = "https://ferricheck.example.com"
  org = "acme"
}
