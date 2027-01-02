# Learn Bray, part 1: Run your first program

Bray is a programming language named after the sound a donkey makes. Like the donkey, it's stubborn. It won't guess what you meant, and it won't go along with something that makes no sense. You can do almost anything in Bray. You just can't do it by accident.

Yes, that means you'll write down a few things that other languages let you skip. In return, Bray finds many of your mistakes before your program has run even once. Other languages like to save them for a Friday afternoon.

This guide teaches the language from the beginning. You should have written programs before, but it doesn't matter in which language. If you know what a variable, a function, and a loop are, you're ready. You don't need to know how a compiler works or where your values live in memory. We'll get to both when they start to matter.

Along the way, we'll write the software for a small delivery business. Customers order sacks of oats, the donkey pulls the cart, and our program keeps track of it all. The donkey thinks that we got the easy part.

## Install Bray

Bray hasn't been released yet, so there's nothing to download and double-click. You build it from its source code instead. Your computer does nearly all of the work, but it won't be quick about it.

First, install what the build needs. The beginning of [Set up a development checkout](../../../CONTRIBUTING.md#set-up-a-development-checkout) lists it for Linux, Windows, and macOS. You can stop reading where it talks about forks. One of the things on the list is Rust, another programming language. Bray's compiler is written in it, but you won't have to write any.

Then open a terminal, which is the window where you type commands instead of clicking on things. Linux and macOS call it Terminal, and on Windows, it's PowerShell. Run these three commands, one after the other:

```sh
git clone https://github.com/bray-language/bray.git
cd bray
cargo xtask install
```

The last one downloads 1 to 2 GB and needs about 25 GB of free disk space. It also takes long enough for you to go and make a coffee (and drink it). Keep the `bray` folder afterward, because the installed compiler still uses parts of it.

When it's done, ask Bray for its version:

```sh
bray --version
```

```text
bray 0.0.0
```

It means every one of those zeros. Bray changes a lot at the moment, and an update can break programs that worked yesterday. If an example in this guide doesn't work, that's our mistake and not yours. Please [tell us](https://github.com/bray-language/bray/issues).

You can write Bray in any text editor. If you use Visual Studio Code, [the Bray extension](../../tools/vscode-extension.md) shows mistakes while you type.

## Create a project

Go to the folder where you keep your projects. If you don't have one, `cd ..` takes you out of the `bray` folder, and that's good enough. Then create a new project:

```sh
bray init deliveries
cd deliveries
```

The new folder holds three files:

```text
bray-package.json
bray-workspace.json
src/main.bray
```

The two JSON files describe the project. They're fine as they are, and we won't touch them for a long time. The code goes into `src`. Open `src/main.bray`, and you'll find the smallest program that does anything at all:

```bray
module app;

func main() {}
```

Run it:

```sh
bray run
```

Bray tells you what it has built, and then nothing happens. That's correct. A program starts at `main`, and ours is empty. The donkey likes this program better than any of the ones that follow.

## Print a line

Let's put it to work anyway. Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;

func main()
{
    std.io.print_line("The donkey is awake.");
}
```

Run `bray run` again. After the lines about the build, the program prints:

```text
The donkey is awake.
```

That's a lot of code to wake one donkey, so let's look at what each line is for.

`module app;` gives this file a name. Larger programs are split into several modules. Ours has one, and it's called `app`.

`using std.io;` says that our module needs another one. `std` is the standard library, which comes with Bray, and `io` is its module for input and output. Without this line, we couldn't print anything.

`func main()` starts a function called `main`, and the braces hold what it does.

`std.io.print_line(...)` calls the function `print_line` from `std.io`. We have to write the whole path, even though we've already said `using std.io`. That's a few more letters to type, but whoever reads the code can see where `print_line` comes from without having to search for it.

The text stands between double quotes, and a semicolon ends the statement. If you come from Python, you'll forget that semicolon about twice a day at first. If you come from JavaScript, you may know people who argue about whether it's needed. In Bray, it's needed.

Line breaks and indentation make no difference to Bray. They do to the people who read your code.

### Write a comment

Two slashes start a comment. Bray ignores the rest of the line:

```bray
// The donkey gets up at six. It was not asked.
std.io.print_line("The donkey is awake.");
```

## Find out what just happened

`bray run` did two things. First, the **compiler** read the whole program, checked it, and translated it into instructions for your processor. Then Bray started the result.

Python and JavaScript work differently. They go through your program while it runs, so a misspelled name on line 200 is only a problem once line 200 gets its turn. That may be next week. In Bray, the compiler looks at every line before the first one runs. If it finds a mistake anywhere, nothing runs at all.

That's also why this command is useful:

```sh
bray check
```

It looks for mistakes without building or running the program. When there are none, it prints nothing. Silence is the highest praise you'll get from Bray.

## Make a mistake

You'll see a lot of error messages while you learn a language. Let's cause one now, while nothing depends on it. Remove the last letter of `print_line`:

```bray
std.io.print_lin("The donkey is awake.");
```

Run `bray check`:

```text
error E6001: could not resolve 'print_lin'

at src/main.bray:7:12..7:20
  |
7 |     std.io.print_lin("The donkey is awake.");
  |            ^^^^^^^^^ name reference
  > help: A similar name exists: 'print_line'.
```

Your terminal shows the full path of the file. Apart from that, most errors look like this one, so it's worth going through it once:

- The first line says what's wrong, and gives this kind of error a number.
- The second line says where. Our mistake is in `src/main.bray` on line 7, from character 12 to character 20.
- Then you see the line itself, with the part that Bray complains about underlined.
- If Bray has an idea about how to fix it, the help comes last. Here, it has guessed correctly.

Put the `e` back. Now remove the semicolon at the end of the same line and check again:

```text
error E3001: expected ';' but found '}'

at src/main.bray:8:1
  |
8 | }
  | ^ insert ';' here
  > help: An expression in a block ends with `;`. If it gives the value of the block, write `yield` before it, or `return` if it gives the result of the function.
help: insert ';'
```

You can ignore `yield` and `return` until we get to them. The rest is the interesting part. The semicolon is missing on line 7, but the error is about line 8. A statement can go on over several lines, so Bray kept reading until it found something that couldn't be part of it. When a line looks perfectly fine and Bray insists that it isn't, look at the end of the line before it.

One more piece of advice. A single mistake can confuse the compiler enough to cause several errors. Fix the first one and check again before you worry about the rest. They're often gone.

Put the semicolon back, too.

## Tidy up

Bray has a formatter. It puts spaces, line breaks, and braces where they belong:

```sh
bray fmt
```

You can write as messily as you like and run this command afterward. It also means that nobody on your team has to discuss where a brace goes. We already had that discussion for you, and the brace goes on its own line.

## Exercises

Each part of this guide ends with a few exercises. Try them before you open the solutions.

1. `std.io.print` prints a text without ending the line. Use it together with `print_line`, so that two statements print the single line `The donkey is awake. It wants breakfast.`
2. Remove the line `using std.io;` and run `bray check`. What does Bray want you to do?
3. Move the `print_line` statement out of `main`, to the end of the file. Run `bray check`. Can you explain the error?

<details>
<summary>Solutions</summary>

**Exercise 1.** `print` adds nothing to the text, so the space between the sentences has to be in there:

```bray
std.io.print("The donkey is awake. ");
std.io.print_line("It wants breakfast.");
```

**Exercise 2.** Bray reports that the path `std.io.print_line` has no matching using declaration, and asks you to declare the module with `using`. It knows which module you mean. It just wants you to say it.

**Exercise 3.** Bray reports an unexpected identifier. Outside of a function, a file can only contain declarations, such as `using std.io;` or `func main()`. They say what exists. Everything that *does* something belongs in a function, because otherwise nobody could tell when it happens. In Python or JavaScript, a statement can stand anywhere and runs when its turn comes.

</details>

## Next up

You've installed Bray, created a project, run a program, and read two error messages without panicking.

[Part 2: Work with values, numbers, and text](02-values-numbers-and-text.md) takes the first orders. We'll calculate what they weigh and cost, and find out what happens when a number gets too big for its place.
