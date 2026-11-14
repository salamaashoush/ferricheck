-- no-transaction
-- Each organization's pending notifications, most urgent and longest due
-- first, which the notifier takes a window of per organization. Built
-- concurrently: notifications takes writes while it builds.
CREATE INDEX CONCURRENTLY notifications_due
  ON notifications (org_id, notification_urgency(event), next_attempt_at)
  WHERE status = 'pending';
