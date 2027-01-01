# Security policy

Bray has no release yet. Security fixes go to the `develop` branch, so check that the problem still exists there before
you report it.

## Report a problem privately

Use [GitHub's private report form](https://github.com/bray-language/bray/security/advisories/new). Only the maintainers
can read the report. Don't open a public issue, discussion or pull request for it.

Describe what an attacker can do, and include the smallest project or program that shows it, the command, the Bray
commit and the platform.

## What belongs in a private report

- A Bray tool that runs code, or reads or writes files outside the project, when a user only opens, checks or formats
  a project.
- A bug in the standard library or the runtime that input from outside can use to attack a program built with Bray.

A compiler crash, a wrong diagnostic or a wrong result without such an attack is an ordinary bug. Open a
[bug report](https://github.com/bray-language/bray/issues/new?template=bug_report.yml) for it.
