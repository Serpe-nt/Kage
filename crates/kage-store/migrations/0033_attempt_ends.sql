-- When the flow of a request was let act: click, type, press or select
-- (F388). Written before its first such input; a request that has it is
-- never run again. NULL: it has not acted.
ALTER TABLE requests ADD COLUMN acted_at timestamptz;

-- Whether no attempt was to follow this one (F455): the pipeline's own word,
-- written with the attempt. A request taken up again whose result was never
-- written ends by it.
ALTER TABLE attempts ADD COLUMN is_final boolean NOT NULL DEFAULT false;

-- The attempts that led the persona to a page of the domain and were counted
-- for it, the last few, newest last (F396): whoever comes to count one of
-- them a second time finds it here.
ALTER TABLE persona_domain_state ADD COLUMN led_by uuid[] NOT NULL DEFAULT '{}';
