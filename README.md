<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="branding/extended-lockup/extended-lockup-white.svg">
    <img src="branding/extended-lockup/extended-lockup-black.svg" alt="The Bray Programming Language" width="460">
  </picture>
</h1>

Bray takes its name from the sound a donkey makes. Like the donkey, it is stubborn, opinionated and thoroughly
unimpressed by your intentions. If your code doesn't make sense, you'll hear about it.

You can do almost anything in Bray. You just can't do it by accident.

## What is Bray?

Bray is a compiled systems programming language with ownership and borrowing instead of a garbage collector. It follows
one idea: nothing important happens by accident. What your code needs, what it changes and what it risks is part of the
code, where people can read it and the compiler can check it.

- **Contracts instead of repeated checks.** State once what a function needs and what it promises. The compiler finds
  the calls that don't keep to it, so the rest of your code can be about the actual work. Where a proof isn't worth the
  effort, the function can declare an assertion instead, and a call that breaks it panics.
- **Concurrency without a second rulebook.** Tasks follow the same ownership and borrowing rules as the rest of your
  code. A task can borrow your local variables, because it always has an owner that waits for it.
- **Syntax you can read.** There are no lifetime annotations. `return` leaves the function and `yield` gives a block its
  value, so the meaning never depends on a missing semicolon.
- **Risks with a name.** You can use raw memory and call C, but a function that does so says it in its signature.
  Contracts apply there too, so you know what foreign code promises even when you can't read it.
- **No locked doors.** Sometimes you know the internals of another package well and need exactly those. You can use
  them, and your code says that you do, so everyone who reads it can see that it was a decision.

## Who is it for?

Bray has no plans to take over the world. A corner of it will do. That corner is for people who like to say what they
mean.

Perhaps you write the checks that nobody else has the energy for, and would rather spend that time on the logic. Or
perhaps you love Rust, but after years of using it, you still look up the syntax. So did Bray's author, who then decided
that writing a compiler would be easier.

## A bakery that can count

```bray
module bakery;

using std.io;

func sell(pos loaves: usize, amount: usize) -> usize
    requires(amount <= loaves)
    ensures(result == loaves - amount)
{
    return loaves - amount;
}

func main()
{
    let at_noon: usize = sell(12, amount = 5);
    let at_night: usize = sell(at_noon, amount = 4);

    std.io.print_line(f"Loaves left: {at_night}");
}
```

This prints `Loaves left: 3`. Seven loaves are left at noon, so you can't sell eight. Try `sell(at_noon, amount = 8)`,
and the donkey stops walking:

```text
error E7149: cannot establish call requirement `(8 <= at_noon)`
```

## Status

Bray is at version 0.0.0, and it means every one of those zeros. There is no release yet, any change can break your
programs, and you build the compiler yourself. Don't use it for anything that you depend on.

Bray runs on Linux and Windows, on x86-64 and ARM, and on Macs with an Apple chip.

## Try it

Build and install Bray from a checkout of this repository. [Set up a development checkout](CONTRIBUTING.md#set-up-a-development-checkout)
names what you need first, and [Install Bray from the checkout](docs/contributing/xtask.md#install-bray-from-the-checkout)
describes the command. Then create a program:

```sh
bray init hello --package hello
cd hello
bray run
```

## Learn more

- [Learn Bray](docs/guides/learn-bray/01-run-your-first-program.md) teaches the language from the beginning. You only
  need to have programmed before, in any language.
- [Bray for Rust developers](docs/guides/bray-for-rust-developers/01-build-and-organize.md) is shorter, with a donkey, a
  pantry and a reasonable amount of oats.
- The [language specification](docs/language/index.md) defines the language, without the donkey.
- The [tool documentation](docs/tools/bray.md) describes the `bray` command.
- The [discussions](https://github.com/bray-language/bray/discussions) are the place for questions and ideas.
- The [contribution guide](CONTRIBUTING.md) explains how to report bugs and work on Bray. Changes to the language go
  through [Bray Enhancement Proposals](beps/README.md).

## License

Bray is licensed under the [GNU Affero General Public License, version 3](LICENSE). The `core` and `std` libraries and
the runtime also have the [Bray runtime exception](RUNTIME-EXCEPTION.md), so you can distribute the programs that you
build with Bray under any license, including a closed one. Third-party code in the repository keeps its own licenses.

The [logo](branding/LICENSE.md) is not open source. Please don't use it for your own project.
