# Do I need a BEP?

**Not yet.** The BEP process starts with Bray's first official release. Until then, use ordinary issues and pull
requests for every change, also for changes to the language.

After the first official release, the answer depends on what you change:

| Your change | What you need |
| --- | --- |
| Add, change or remove language syntax or semantics | A BEP |
| Substantially change an interface or the behavior of an official library or tool | A BEP |
| Change how the project is governed, or one of its policies or procedures | A BEP |
| Fix code that doesn't do what the specification says | A pull request |
| Refactor code, or make it faster without changing its behavior | A pull request |
| Correct or improve documentation | A pull request |
| Settle what an unclear part of the specification means | Ask a maintainer. It needs a BEP if the answer is new behavior. |

[BEP 1](bep-0001.md#changes-that-require-a-bep) has the exact rules.

## How a BEP becomes a decision

1. **Discuss.** You can ask for feedback in the **BEPs** category of the
   [discussions](https://github.com/bray-language/bray/discussions) before you write anything.
2. **Submit.** Write the proposal from the [template](template.md) and open a pull request. An editor gives it a number
   and merges it with the status Draft. That publishes the text and approves nothing.
3. **Improve.** People respond in the discussion of the BEP, and you update the text.
4. **Review.** You ask for the status In review once no core question is open.
5. **Final comments.** The decision-maker proposes an outcome. Everyone has 14 days to respond.
6. **Decide.** The decision-maker accepts, rejects or defers the BEP and writes down why.

The [submission guide](submit-a-bep.md) describes each step for authors.
