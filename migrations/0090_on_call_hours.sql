-- A layer's weekly hours as instants between `since` and `until`: each
-- local day's window in the schedule's time zone, so daylight saving moves
-- them as the clock does. A window whose end is not after its start runs
-- past midnight.
CREATE FUNCTION layer_hours(l on_call_layers, tz text, since timestamptz, until timestamptz)
RETURNS TABLE (start timestamptz, finish timestamptz) LANGUAGE sql STABLE AS $$
  SELECT (d::date + (h->>'from')::time) AT TIME ZONE tz,
         (d::date + (h->>'to')::time
            + CASE WHEN (h->>'to')::time <= (h->>'from')::time THEN interval '1 day' ELSE interval '0' END) AT TIME ZONE tz
  FROM generate_series((since AT TIME ZONE tz)::date - 1, (until AT TIME ZONE tz)::date, interval '1 day') AS d,
       jsonb_array_elements(l.hours) AS h
  WHERE extract(isodow FROM d)::int - 1 = (h->>'day')::int
$$;
