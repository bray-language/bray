# Release Bray

Bray has no release yet. This page collects what has to happen for one.

## Before the first official release

- Adopt [BEP 1](../../beps/bep-0001.md#validation-and-adoption). The BDFL records the decision in its discussion, with
  the approved revision and the release date as the effective date. From then on, the BEP process applies.
- Remove the notices that the BEP process hasn't started. They are in the
  [contribution guide](../../CONTRIBUTING.md#propose-a-language-feature-or-substantial-change), the
  [BEP index](../../beps/README.md), [Do I need a BEP?](../../beps/do-i-need-a-bep.md), the
  [submission guide](../../beps/submit-a-bep.md) and BEP 1.

## For every release

- [Build the compiler for distribution](xtask.md#build-the-compiler-for-distribution) and
  [sign the toolchain](xtask.md#sign-a-released-toolchain).
