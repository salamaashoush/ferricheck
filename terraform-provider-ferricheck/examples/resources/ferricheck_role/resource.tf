resource "ferricheck_role" "responder" {
  name            = "Incident responder"
  description     = "Runs checks and answers incidents in every project it reaches."
  base            = "viewer"
  project_actions = ["checks.run", "incidents.respond"]

  # Where its holders move if the role is destroyed while held.
  replacement_on_delete = "viewer"
}
