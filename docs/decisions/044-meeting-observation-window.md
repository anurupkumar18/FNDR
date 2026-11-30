# Meeting context uses a scheduled cutoff, not inferred attendance

The existing next-meeting card searched all retained history for the event title. It could surface an old observation without saying whether it preceded the last occurrence.

The card now reads a bounded 30-day calendar window after the existing calendar opt-in. A previous scheduled occurrence must share the EventKit identifier and calendar, have a nonempty title, and have ended before both now and the next occurrence. Declined, canceled, all-day, malformed and overlapping events cannot establish the cutoff. Otherwise the card explicitly uses the last 72 hours. Search receives the exact half-open capture-time range; each returned memory is reread and checked against current visibility and that range.

Matching a title to a Resume Work thread remains a heuristic. The card labels its rows “Potentially related observations” and shows retained source text rather than presenting generated summaries as decisions or completed work. A scheduled cutoff never asserts attendance. Apple documents identifier lookup as locating the first occurrence: [EventKit event lookup](https://developer.apple.com/documentation/eventkit/ekeventstore/event(withidentifier:)).

Calendar setting changes invalidate the shared privacy generation. A brief snapshots that generation before reading inputs and checks it before returning. The card subscribes before its first request, clears existing content after an invalidation, rejects obsolete replies, and offers retry after failure using existing components and tokens. Current-row rereads do not provide atomic historical revision guarantees; source observation provenance remains a separate prerequisite.

Validation: 10 calendar native tests, 8 card tests and frontend typecheck passed. Synthetic cases cover mismatched identifiers/calendars, invalid prior occurrences, latest ended occurrence, stale replies, privacy invalidation and retry. No real-calendar permission prompt or actual event content was used.

Open: explicit series-to-project association, exact claim-level task/decision status, recording association and packaged accessibility qualification are still required for the complete meeting change brief.
