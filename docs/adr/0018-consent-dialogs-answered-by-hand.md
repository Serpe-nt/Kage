# ADR 0018: A persona answers a consent dialog by hand, refusing by default

Status: accepted by the owner (round G, F89: "Yes, reject by default",
relayed to the consent lane on 2026-12-21). The owner decided that a
persona answers, by hand, and refuses unless a site's policy says
otherwise; and, on 2026-12-21, how it refuses a dialog whose first layer
shows no refusal (point 4), which visits answer (point 6) and that it
waits for no late dialog (point 3). The rest of
the design is the consent lane's; the points marked "lane default" were
put to the planning session and stand until the owner says otherwise.

## Context

Most sites a persona reads in the EU and the UK show a consent dialog
over the page on the first visit: a cookie banner of a consent platform
(OneTrust, Didomi, Usercentrics, Cookiebot and others) or one the site
wrote itself. Before 2.2 Kage left every dialog where it was. The page
behind it was still captured (the dialog is part of the document), but a
persona read the page with a box over it, scrolled under it, and met the
same box on every later visit, because nothing was ever answered. A
person who reads a site twice has answered its dialog; one who never
answers, visit after visit, is not one. Loading an address (which the
driver does; no address is typed, F64) already reaches a page without a
click on the site; it stays the fallback for whatever the dialog hides.

The owner's decision (F89) is that a persona answers the dialog like a
person, before it starts reading, and refuses everything that is not
essential unless the site's policy says to accept.

## Decision

1. **Recognisers are data.** `policies/consent-dialogs.yaml` names, per
   platform, a marker (something that shows the platform is on the page
   before its dialog is), the dialog, an open shadow root's host where the
   platform draws in one, the controls that refuse and accept, and its
   settings layer (the control that opens it, the layer, its plain
   refusal, its save and its choices). A fallback by visible text names
   the words of a consent dialog's container and of its buttons in six
   languages. The file is optional (a
   directory of before 2.2 recognises nothing), validated with the other
   policy files, and reloaded with them: Kage sends what it holds with
   every navigation that asks for an answer, so a change reaches the next
   page and the sidecar keeps nothing.
2. **The answer is a click of the persona's own hand.** The sidecar reads
   the page from its isolated world only (no script in the page's world,
   no change to the document), finds the dialog and the control for the
   answer, thinks for a moment, moves the pointer to the control and
   presses it, through the same input path, pacing and seeded draws as
   every other click (XTEST, trusted events, the persona's own speed).
   Never a script click, never an element removed or hidden. The draws of
   the answer come from a stream of their own
   (`SeededRandom(personaSeed, "consent:<attempt seed>")`), so the
   answer draws nothing from the request's own stream: the next draw of
   the visit is the one it would have been without a dialog. What follows
   starts from where the click left the pointer, so its paths and flicks
   are drawn from there. A tab the click opens is looked at for a moment,
   and the persona goes back to its page, as in a flow (F280, F338): the
   same code, the same time, drawn from the stream of such looks. The tab
   is closed then. A page that goes on to another document on the answer is
   waited for, and the hand comes to it as to any page: the mouse moves
   over it before the wheel turns (F339), drawn from the request's stream,
   as on any page. An answer that starts a download leaves the page as it
   is, and the hand goes on from where it is (F375).
3. **When.** After the page loaded and any challenge was waited out, and
   before the first scroll. A dialog the platform's marker announces but
   that is not shown yet is looked for every 200 ms for at most `look`
   (drawn between half and all of it per page). The shipped `look` is 0:
   the owner's decision of 2026-12-21 ("No pause": scroll as usual and
   answer a late dialog when it shows up, as a person does; no repeated
   pause a site could notice). A platform's loader stays on the page
   after the answer, so a wait would come back on every later visit, a
   pause before the first scroll that a site could time. A dialog that shows only once the
   persona scrolls is answered between two flicks of the wheel, or after
   the last one, which covers a late one too. Only a dialog in the viewport
   counts, and only a control in it is clicked: a notice further down the
   page is answered once it is scrolled to, never by scrolling to it
   first, and one that shows before its controls do is looked at again
   between flicks. The time the look and the answer take comes out
   of the page's patience; where nothing is scrolled it comes on top, and
   both bounds of a navigation (Kage's and the sidecar's) count the look
   and 30 s for the answer (two layers). One answer per page at most.
4. **What it answers.** The site's domain policy says it: `consent:
   reject` (the default, D56), `accept`, or `leave` (look for no dialog,
   as before 2.2). Where the answer is a refusal and the first layer shows
   none, the persona opens the dialog's settings by hand, as a person who
   refuses would, and clicks a plain "Reject all" there, else a "Save"
   whose choices all read off as the layer shows them, those the
   recogniser names and every other the layer draws (read again once the
   pointer rests on the save). It never turns a choice itself, nor clicks
   a "Reject" that is one purpose's: the fallback's settings layer has
   phrases of its own that refuse everything, and words that two buttons
   of one dialog say are neither's. The settings it opens are the
   dialog's own, and only where the dialog has no refusal, further down or
   left as the next paragraph says. A settings layer with neither control,
   one whose save would keep a choice on, and one that never opens are
   left (`no_control` on layer 2, after the one click that opened them).
   This is the owner's decision of 2026-12-21 ("Reject via settings": open
   Settings and click a plain "Reject all" or "Save" with everything off,
   as a person who rejects would; with no such button, leave the dialog).
   An accepting answer is always on the first layer; a dialog without it
   there is left. A dialog with no control for the answer and no settings
   the recognisers name is left as it is (`no_control` on layer 1). A
   dialog that is still shown after the click is reported `still_shown`;
   the persona does not click again.

   A refusal of the fallback that is one word ("Decline") does not say what
   it refuses, and the name of an element does not say it either (F332). It
   is pressed only where the text of its dialog says "cookie" and something
   in the dialog accepts, in the words of the file: a link or a button of a
   form counts there, and is never pressed itself. Text that is folded away
   counts too, that of a script or a style does not. Else it is not pressed,
   the settings of its dialog stay closed, and a dialog with no other
   refusal is left (`no_control` on layer 1, unless another dialog is
   answered). A refusal of more than one word ("Reject all") says it, and
   needs neither.

   The persona may go on to another dialog in view: it presses a refusal
   there, or opens the settings there unless the first dialog with an
   acceptance in view, or the first with a settings button beside one, has
   a refusal. This is the owner's decision of 2026-12-23 ("Yes, answer the
   other": the other box is usually the real cookie dialog, so more of
   those get a refusal; once in a while it is not about cookies either).
5. **Where the answer is kept.** By the site, in the persona's own
   profile: the cookie or local storage entry the platform writes on the
   click lives in the persistent browser profile like every other cookie,
   so the next visit sees no dialog. Kage keeps no table of answers
   (migration 0025, once set aside for one, went to F268: what a job's
   item waits for).
6. **Who answers.** Human visits at level 3 and warm-up visits, each as
   the policy of the site that shows the dialog says, also after a
   redirect or a client redirect to another site (owner, 2026-12-24, F313:
   "The box belongs to the site that shows it, so its own setting
   applies."; before 3.0 it was that of the site that was asked for). Where
   the tab goes on to another site while the hand is on its way to a
   control, nothing is pressed there for the site before: the persona looks
   anew, as the new site says, within the time of one answer (a read that
   the navigation cuts ends the hand's work, as ever: F192) (owner, 2026-12-21:
   "Level 3 only": human visits and warm-up visits answer the dialog; level 2
   visits stay still, as they do today, and leave it). A still visit (level 2)
   sends no input and answers nothing; the sidecar contract refuses consent
   options on a still visit. A flow scrolls and clicks where its steps say and
   is not asked.
7. **What is reported.** The sidecar contract 1.10.0 (minor, additive)
   carries the options in `behavior.consent` and the report in the
   result's `behavior.consent`: `outcome` (`not_seen`, `answered`,
   `no_control`, `not_on_control`, `still_shown`), `platform` (an id of
   the file, `text` for the fallback, null when nothing showed), `asked`,
   `answered` and `layer` (1, 2 where the persona opened the settings,
   null when nothing showed), so that a dialog left untouched, one left
   after its settings were opened and one refused on its settings are
   told apart. The public result shows the same under
   `behavior.consent`, absent when nothing was asked. The metric
   `kage_consent_dialogs_total{engine,platform,outcome,layer}` counts
   them, warm-up visits included, the platform label bounded to the ids
   the navigation named. Logs name the
   platform and the answer, never the URL or what the dialog said.

## Consequences

- What a site can see is a person's click on the control of its own
  dialog: a trusted pointer that travelled there, a pause before it, and
  the record its platform writes. Reading the page from the isolated
  world is not visible to the page. A page without a dialog sees no input
  at all from this: one read, no wait (no marker), and the visit sends
  the same input as before (tested in both browsers).
- A refusal is stored by the site under the persona's identity, as a
  person's would be; a later `accept` policy for the same site does not
  show the dialog again until the site asks again.
- A visit with a dialog takes a second or two longer, a few more where
  the settings are opened: the thinking pauses and the hand's travel come
  out of the persona's time on the page.
- A refusal through the settings is two clicks a site sees; one left
  there is one click and an open settings layer the persona reads under.
  Only the shipped OneTrust recogniser writes its settings layer out in
  full (from its markup; Usercentrics' in part); another platform's is
  added to the file when known. A wrong `choices` selector reads no
  choice, and no choice read is no save: the dialog is left, never saved
  with a purpose on.
- What a dialog is, is read from the page: a platform's dialog in view,
  or, for the fallback, a refusal or an acceptance in view inside an
  element whose name holds a word of the file or a dialog whose text says
  "cookie". Under `consent: accept` a fallback "accept" inside an element
  a site named with such a word (a terms update in a "privacy" box, say)
  would be clicked; the default refuses, and an accepting site is the
  operator's choice.
- A dialog with a refusal of one word is left where its text does not say
  "cookie" or nothing in it accepts in the words of the file, though a
  person would refuse there. An operator adds the wording of an accepting
  button to `accept`, and the next page uses it. Where the
  named element holds the buttons alone and none of them says "cookie", a
  word in `container` that names the element around both the text and the
  buttons helps instead.
- Known limits of the words: a box that says "cookie" for another reason, a
  refusal of several words that names nothing ("Nicht einverstanden"), a
  "Reject all" of something else in a box with a matching name, and a box
  inside an element of the page that itself passes for a consent dialog are
  answered as a consent dialog is.
- Not covered: dialogs inside frames (the TCF frames of some platforms),
  dialogs in closed shadow roots, level 2's crawl clicks and flows. A page
  that goes on to another document under a look of the reading, some time
  after the answer, ends the behavior as any page that moves does (F192). Each is a follow-up, not a silent gap: the
  report says `not_seen` or `no_control`.
- The recognisers age as platforms change their markup. They are data:
  an operator fixes a selector in the file and the next page uses it.
  The fixtures that test them are written by hand (`tests/fixtures/site/
  consent.mjs`); no real platform's script or site is ever fetched.
