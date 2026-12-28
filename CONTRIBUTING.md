# Contributing to inflexa-packages

This repository is part of Inflexa. The [contribution guide of Inflexa](https://github.com/inflexa-ai/inflexa/blob/main/CONTRIBUTING.md) applies here too. This file gives the rules that each pull request in this repository must obey.

The project obeys the [Code of Conduct](./CODE_OF_CONDUCT.md) and the [governance model of Inflexa](https://github.com/inflexa-ai/inflexa/blob/main/GOVERNANCE.md). Read both.

## Before you start

- Search the [issues](../../issues) for a duplicate before you open a new issue.
- For a large change, open an issue first. Then the maintainers and you can agree about the approach before you do the work.

## Make a change

- Fork the repository, and make a branch from `main` in your fork. Then open the pull request from that branch.
- Use [Conventional Commits](https://www.conventionalcommits.org/), for example `fix: correct a typo`.
- Keep each pull request to one change.
- In the description of the pull request, tell what changed and why. Link the issue that it closes.
- If you change the pinned release of `inflexa-pkg` in `images/Dockerfile`, do the check in ["Examine a binary of a release"](./README.md#examine-a-binary-of-a-release) for each pinned binary. Put the command, its output, and the `sha256sum` of the file, which must be the `--checksum` of the pin, into the description of the pull request.

## Review

A maintainer must approve each pull request before it merges. The review obeys the [governance model of Inflexa](https://github.com/inflexa-ai/inflexa/blob/main/GOVERNANCE.md).

## Developer Certificate of Origin (DCO)

Inflexa uses the [Developer Certificate of Origin](https://developercertificate.org/) (DCO), version 1.1. The DCO is a statement that you have the right to submit your contribution under the license of the project. To agree to it, add a sign-off to each commit:

```bash
git commit -s -m "fix: correct a typo"
```

The sign-off adds the line `Signed-off-by: Your Name <your@email>` to the commit message. A CI check reads each commit for this line. If you forget the sign-off, run `git commit --amend -s`. For more than one commit, do a rebase and add the sign-off to each commit.

When you contribute, you agree that your contribution is under the [`LICENSE`](./LICENSE) of the project. The Git history is public, thus use a name and an email address that you can show in public.

## Security issues

Do not report a vulnerability in a public issue, a pull request, or a discussion. Obey the private process in [`SECURITY.md`](./SECURITY.md).

## Trademarks

You can use, fork, and change the content under the license. The Inflexa name and logo are trademarks, and the [trademark policy of Inflexa](https://github.com/inflexa-ai/inflexa/blob/main/TRADEMARK.md) gives the rules. If you distribute a changed fork, give it a different name.
