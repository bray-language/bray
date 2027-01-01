# Bray

Bray is a compiled programming language for people who like Rust's ownership and borrowing, but want the compiler to
check more of what they mean. Values are immutable by default, arguments have names, and a function can state what it
needs and what it promises, which the compiler proves before the program runs.

Bray is also what happens when a stubborn donkey becomes a programming language: when things stop making sense, it
brays and refuses to move.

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

This prints `Loaves left: 3`. Seven loaves are left at noon, so `sell(at_noon, amount = 8)` doesn't compile:

```text
error E7149: cannot establish call requirement `(8 <= at_noon)`
```

## Status

Bray is at version 0.0.0 and has no release. You can write and run programs with it, but any change can break them, and
you build the compiler yourself. Don't use it for anything that you depend on.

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

- [Bray for Rust developers](docs/guides/bray-for-rust-developers/01-build-and-organize.md) teaches Bray to people who
  know Rust.
- The [language specification](docs/language/index.md) defines Bray's syntax and semantics.
- The [tool documentation](docs/tools/bray.md) describes the `bray` command.
- The [contribution guide](CONTRIBUTING.md) explains how to report bugs and work on Bray.
- The [discussions](https://github.com/bray-language/bray/discussions) are the place for questions and ideas.
- The [BEP index](beps/README.md) lists formal proposals and links to the proposal process.

## License

Bray is licensed under the [GNU Affero General Public License, version 3](LICENSE). The `core` and `std` libraries and
the runtime also have the [Bray runtime exception](RUNTIME-EXCEPTION.md), so you can distribute the programs that you
build with Bray under any license, including a closed one. Third-party code in the repository keeps its own licenses.
