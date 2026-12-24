# ADR 0025: A fix of a released version from a branch of its own

Status: accepted on 2026-12-24 by the owner: "yes to both, merge it and
create the 2.2 branch". The question as it was put: "May I create a
protected branch for 2.2 on GitHub and change Kage's release script so that
it also accepts versions from that branch?" It amends D49 and
[spec §21](../01-spec.md).

## Context

Every release was tagged on `main`, and `release.yaml` refused a tag on any
other commit. `main` is past 2.2.0 by two waves of work, with migrations, a new
sidecar contract and changes of behaviour. A small fix for 2.2 would wait
for all of that, and come with it.

## Decision

1. **`release/X.Y` holds the fixes of a released X.Y** while `main` is past
   it. It begins at the commit of the last `vX.Y.Z` tag and takes fixes
   only.
2. **It is protected as `main` is**, before its first pull request: pull
   requests only, `ci-ok` required and up to date, linear history, no force
   push, no deletion, administrators included.
3. **`release.yaml` accepts a tag whose commit is on `main` or on the
   release branch of the tag's own X.Y**
   (`scripts/check-release-tag.sh`). The branch of another version does not
   count. All else stays as D49 has it: the tag is signed by a key that the
   list on `main` holds, and names the workspace's version.
4. **`latest` names the highest version**, for the images and for the GitHub
   release. A fix of an older version leaves it where it is.
5. **A fix goes to `main` too**, in a pull request of its own, unless `main`
   does not have the fault. The version's section of the changelog goes
   there with it.

## What was not chosen

- **Releasing `main` as the next minor version.** The fix waits for the
  whole wave, and who wants the fix has to take the wave.
- **Accepting a signed tag on any commit.** The signature says who tagged,
  not that the commit went through a pull request and `ci`.
- **Running `ci` on each push to a release branch.** The branch only takes a
  pull request that is up to date, so its merge has the tree `ci` ran on.
  The runbook has it compared.

## What follows

`release.yaml` runs as the tagged commit has it, so a release branch that
begins before this decision takes the change with its first pull request.
`docs/runbooks/repo.md`, "A fix of a released version", has the steps.
