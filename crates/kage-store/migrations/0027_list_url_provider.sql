-- Proxies whose list is served at a URL (spec §7.1, F70).
ALTER TABLE proxies DROP CONSTRAINT proxies_provider_check;
ALTER TABLE proxies ADD CONSTRAINT proxies_provider_check
    CHECK (provider IN ('webshare', 'static', 'list_url', 'host'));
