# Every Job confirmation re-reads its sources

Enter on any ready Job launch or reopen sheet starts a new read round, even when
the displayed facts are brand new. This follows the maintainer's
[2026-11-22 decision on #104](https://github.com/Raudbjorn/den/issues/104#issuecomment-7071712514),
which supersedes the earlier displayed-facts proposal in PR #119. It extends
Land's existing confirmation round (#109), without a second reader or an age
threshold. Periodic surveys (#57) are a separate feature.

## Required sources

Every Job needs GitHub's viewer and fresh Repo metadata. A fork's Repo read
includes its Upstream metadata; targeting an unwatched Upstream does not require
watching that Owner. The following lists and their relevant detail coverage must
also be complete; an absent required coverage entry is not success.

| Subject | Additional sources |
| --- | --- |
| PR: Finish draft, Resolve conflicts, Fix CI, Address review, Review, Request review, Add screenshots, Merge | Repo PRs and their detail coverage, including checks, requests, threads, Review Points and configured screenshot facts |
| GitHub Issue: Triage or Implement | Repo Issues and Issue details |
| Branch: Open PR or Prune or revive | Repo Branches and PRs |
| Run: Fix CI | Repo Runs |
| Linear Issue: Start or Implement | Workflow viewer, assigned Issues, configured Start lists, team states used by the proposed write, and the chosen Repo |
| Land | Linear attachment sources plus member PR facts and follow-up member-state reads |

A PR in a Workflow also needs that Workflow's Linear viewer and Issue lists,
because new attachments can change its Job context or Landing Group. Its latest
review-with-comments list must be complete for Workflow review rules. Unrelated
Workflow failures do not block a GitHub-only Job. A recorded Land Job reopened
from a member includes the recorded group's Issue and members in its read set.

## Confirmation and age

The App reuses its bounded GitHub, Linear and member-state lanes. An earlier
in-flight round cannot authorize this confirmation: wait, then press Enter.
Failed, partial, missing or cancelled required reads launch nothing and name the
source; Enter retries and Escape cancels. A late answer cannot revive a cancelled
confirmation. Current readers may fetch more than the required sources.

After successful reads, the existing planner compares the displayed plan with
the new one. A changed Next Step, permission mode, settings trust, reviewers,
landing members, base/head or generated prompt displays the updated plan and
asks again. Reconfirmation performs another read. Reopening resumes the recorded
Job, including when no new Next Step exists; it rechecks sources and current
settings trust without replacing that session with a newly decided Job.

Every launch sheet shows **AGE**, the oldest required fact timestamp for its
displayed plan, alongside the existing header and OBSERVED fields. Carried facts
keep their earlier timestamps; a failed confirmation does not make the displayed
plan look fresh. Explicit Repo results do not inherit another Repo's carried age.

## Consequences

Every confirmation adds service reads and latency, including coding Jobs and
reopens. Offline or incomplete required reads prevent launch. There is no TTL,
new configuration, dependency or persisted schema. The pending round and displayed
plan timestamp are in-memory App state.

Executor head verification, Merge/Land head pins and confirmed Linear pre-write
rereads remain necessary. Reads are not an atomic service transaction: changes can
still race a successful read. Ground Rules and Job permission modes remain
instructions and tool settings, not a sandbox. This decision grants den no new
GitHub, Slack or Linear write authority (ADR-0002 and ADR-0004).
