-- Why a run stopped paging before its plan ran out: its incident was
-- attached to this one, which pages for the outage. Detaching the incident
-- while it is still open resumes the run where it stopped.
ALTER TABLE escalation_runs ADD COLUMN stopped_for uuid REFERENCES incidents(id) ON DELETE SET NULL;
