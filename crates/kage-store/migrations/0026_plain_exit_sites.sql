-- The sites a plain exit was ever chosen for (spec §25, F74). `site_exits`
-- holds the exit a site has now and forgets it when the exit is released:
-- once its entry is given a country, its proxy carries a persona. The site
-- has then seen that address as a program, and is never read from it as a
-- person: this table is what says so, for good (a proxy's row is never
-- deleted). It names the proxy and not the persona, since a proxy outlives
-- the personas that are made for it, and the address the proxy left by,
-- since an address outlives the proxy's row.
CREATE TABLE plain_exit_sites (
    site       text NOT NULL,
    proxy_id   uuid NOT NULL REFERENCES proxies (id),
    -- The address the exit left by then, as its last probe that got through
    -- saw it; empty when none ever did. One proxy may have several: a
    -- vendor moves it, and the site has met each.
    exit_ip    text NOT NULL,
    since      timestamptz NOT NULL,
    PRIMARY KEY (site, proxy_id, exit_ip)
);

CREATE INDEX plain_exit_sites_proxy_idx ON plain_exit_sites (proxy_id);
CREATE INDEX plain_exit_sites_exit_ip_idx ON plain_exit_sites (exit_ip);

-- What is known of the time before: the exits the sites have now. One that
-- was released already left no record.
INSERT INTO plain_exit_sites (site, proxy_id, exit_ip, since)
SELECT site_exit.site, proxy.id, coalesce(proxy.last_health ->> 'exit_ip', ''),
       site_exit.chosen_at
FROM site_exits site_exit
JOIN proxies proxy ON proxy.id = site_exit.proxy_id;
