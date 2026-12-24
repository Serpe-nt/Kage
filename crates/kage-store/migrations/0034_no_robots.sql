-- Kage reads no site's robots.txt any more (ADR 0027, D64): what it kept of
-- the files goes, and so does what a result said of them.
--
-- A fetch that ended `robots_denied` is a `provider_error` from here on, and
-- an address a crawl left out for the file is one its rules denied: neither
-- name can be read any more.

DROP TABLE robots_cache;
ALTER TABLE results DROP COLUMN robots;

UPDATE crawl_frontier SET skip_reason = 'denied' WHERE skip_reason = 'robots_denied';

UPDATE persona_domain_state SET last_outcome = 'provider_error' WHERE last_outcome = 'robots_denied';
ALTER TABLE persona_domain_state
    DROP CONSTRAINT persona_domain_state_last_outcome_check,
    ADD CONSTRAINT persona_domain_state_last_outcome_check CHECK (last_outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied'));

UPDATE requests SET outcome = 'provider_error' WHERE outcome = 'robots_denied';
ALTER TABLE requests
    DROP CONSTRAINT requests_outcome_check,
    ADD CONSTRAINT requests_outcome_check CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied'));

UPDATE attempts SET outcome = 'provider_error' WHERE outcome = 'robots_denied';
ALTER TABLE attempts
    DROP CONSTRAINT attempts_outcome_check,
    ADD CONSTRAINT attempts_outcome_check CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied'));

UPDATE results SET outcome = 'provider_error' WHERE outcome = 'robots_denied';
ALTER TABLE results
    DROP CONSTRAINT results_outcome_check,
    ADD CONSTRAINT results_outcome_check CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied'));

UPDATE job_items SET outcome = 'provider_error' WHERE outcome = 'robots_denied';
ALTER TABLE job_items
    DROP CONSTRAINT job_items_outcome_check,
    ADD CONSTRAINT job_items_outcome_check CHECK (outcome IN (
        'ok', 'challenge_passed', 'challenge_failed', 'captcha', 'rate_limited', 'forbidden',
        'soft_block', 'provider_error', 'timeout', 'ssrf_denied'));
