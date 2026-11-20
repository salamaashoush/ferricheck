resource "ferricheck_network_allowlist" "this" {
  entries = [
    { cidr = "203.0.113.0/24", note = "Office" },
    { cidr = "2001:db8::/32", note = "VPN" },
  ]
}
