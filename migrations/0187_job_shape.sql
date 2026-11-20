-- Everything a runner's capabilities are matched against (job_matches,
-- pool_admits), as one key. Jobs of one shape are all runnable by a runner
-- or none is, so the claim's indexes group the queue by it and a claim
-- seeks past the shapes its runner cannot run instead of reading them.
-- Each value is quoted, so two shapes never share a key.
CREATE FUNCTION job_shape(kind text, browser text, browsers text[], labels text[], isolation text) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT format('%L %L %L %L %L', kind, browser, browsers, labels, isolation)
$$;
