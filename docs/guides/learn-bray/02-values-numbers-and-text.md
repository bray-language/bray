# Learn Bray, part 2: Work with values, numbers, and text

The donkey is awake, and the first customer is at the door. Ada wants three sacks of oats. In this part, we'll write down her order, calculate what it weighs and costs, and print it in a form that a human can read.

We'll keep using the `deliveries` project from [part 1](01-run-your-first-program.md). If you don't have it anymore, create a new one with `bray init deliveries`.

## Give a value a name

Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;

func main()
{
    let sacks: i32 = 3;

    std.io.print_line(f"Ada ordered {sacks} sacks");
}
```

Run `bray run`. It prints:

```text
Ada ordered 3 sacks
```

`let` creates a value and gives it a name. After the colon comes its **type**, which says what kind of value it is. `i32` is a whole number, and we'll see in a moment what the 32 is about.

A name keeps its type. `sacks` is a number, and it will never turn into a text halfway through the program. Bray can usually work out the type by itself, so `let sacks = 3;` does the same. We'll write the types down in this guide, because they make the examples easier to follow.

The `f` in front of the text lets us put values between braces. Python and JavaScript have the same idea, with slightly different punctuation.

## Change a value on purpose

Ada calls. She needs two more sacks. Leave an empty line after the `let` and add this:

```bray
sacks += 2;
```

`sacks += 2` is short for `sacks = sacks + 2`. Run `bray check`:

```text
error E7037: 'sacks' can't be changed here, because the code has no mutable access to it

at src/main.bray:9:5..9:9
  |
9 |     sacks += 2;
  |     ^^^^^ this needs mutable access
  > help: Declare the binding, parameter or method with `mut`, as in `let mut name`, `case ?mut name` or `mut func`, or take a `&mut` borrow instead of a shared one.
```

In Bray, a value stays the way it was created unless you say that it can change. The help lists every way to say so, including some that we haven't met yet. We need the first one. Add `mut`, which is short for mutable:

```bray
let mut sacks: i32 = 3;
```

Run `bray run`. Ada gets her oats:

```text
Ada ordered 5 sacks
```

Why make you ask for it? Because most values never change, and it's good to know which ones do. When you read somebody's code and see `let` without `mut`, you can stop watching that value. It will still be the same twenty lines further down.

If you know JavaScript, be careful with the words. Bray's `let` is JavaScript's `const`, and Bray's `let mut` is JavaScript's `let`. If you know Python, remember that `sacks = 5` only changes a value that already exists. To create one, you need `let`.

## Calculate something

A sack of oats weighs 25 kg, and the cart holds ten of them. There are also 37 sacks in the barn that somebody has to move. Add this to the end of `main`:

```bray
let weight: i32 = sacks * 25;

std.io.print_line(f"They weigh {weight} kg");

let waiting: i32 = 37;
let full_carts: i32 = waiting / 10;
let left_over: i32 = waiting % 10;

std.io.print_line(f"Barn: {full_carts} full carts and {left_over} more sacks");
```

Run `bray run`. The new lines are:

```text
They weigh 125 kg
Barn: 3 full carts and 7 more sacks
```

`+`, `-`, and `*` do what you'd expect. `/` may not. When you divide two whole numbers, you get a whole number, and the rest is dropped. 37 divided by 10 is 3. To get the rest, use `%`. The remainder is 7. C, Java, and Go do the same. In Python, you'd write `//`, and in JavaScript, you'd get 3.7 and would have to cut off the rest yourself.

There's also `**` for powers, so `2 ** 10` is 1024. `*` and `/` come before `+` and `-`, as you learned in school, and parentheses change the order.

If you've used another language, you may want to add one sack with `++`. Add this to the end of `main`, and run `bray check`:

```bray
sacks++;
```

```text
error E3009: Bray doesn't write this as '++'

at src/main.bray:23:10..23:11
   |
23 |     sacks++;
   |          ^^ not a Bray form
   > help: Add one with `count += 1` and subtract one with `count -= 1`.
```

Bray recognizes a lot of what people write in other languages, and tells you how to write it here. So if you don't know how to say something in Bray, try it the way you know. The error will often teach you the right one. Then remove the line again.

## Name the numbers that never change

`25` and `10` are in the middle of our calculations, and whoever reads them has to guess what they mean. Bray has constants for that. Add these lines between `using std.io;` and `func main()`:

```bray
const SACK_WEIGHT: i32 = 25;

const CART_SIZE: i32 = 10;
```

Then use the names in `main`:

```bray
let weight: i32 = sacks * SACK_WEIGHT;
```

```bray
let full_carts: i32 = waiting / CART_SIZE;
let left_over: i32 = waiting % CART_SIZE;
```

Run `bray run`. The output is the same as before, but the code now explains itself. And if the donkey ever gets a bigger cart, there's only one line to change.

What's the difference between `const` and a `let` without `mut`? A constant is fixed when the program is compiled, so it can't depend on anything that's only known later, such as what a customer types. In return, every function can use it. Constants are written in capital letters, so that you recognize them when you meet one.

## Pick a type for a number

So far, every number has been an `i32`. There are others, because a computer stores a number in a space of a fixed size. The size decides which numbers fit:

| Type    | Holds                                            | Good for                                 |
|---------|--------------------------------------------------|------------------------------------------|
| `i32`   | Whole numbers up to about 2 billion, and below 0 | Most whole numbers                       |
| `i64`   | Whole numbers with up to 18 digits, and below 0  | Whole numbers that don't fit into `i32`  |
| `u8`    | 0 to 255                                         | Single bytes                             |
| `usize` | 0 up to a very large number                      | Counting things, and positions in a list |
| `r64`   | Numbers with a decimal point                     | Measurements and averages                |

The number in the name is the size in bits. The letter says what kind of number it is. `i` stands for integer, which is a whole number. `u` is an unsigned one, which can't be negative, and `r` is a real number. `usize` has no number in its name, because its size depends on the computer. [The specification](../../language/types/scalar-types.md) has the complete list. When you don't know which one to use, take `i32` for whole numbers and `r64` for the others.

### When a number doesn't fit

The donkey counts its visits to the water trough. It expects to stay below 255, so it picks a `u8`. Add this to the end of `main`:

```bray
let mut visits: u8 = 250;

visits += 10;

std.io.print_line(f"Visits: {visits}");
```

Run `bray run`. The program prints the lines that we already had, and then it stops with this message:

```text
panic at src/main.bray:29:5: integer overflow: the result of the addition does not fit in u8
```

A `u8` has room for 255, and 260 is too much for it. This is called an **overflow**. When a Bray program notices something like this, it stops and says where. That's called a **panic**, which is a big word for somebody calmly pointing at line 29.

Other languages handle it differently. In C or Go, the number starts again from zero, and the program goes on with 4 visits as if nothing had happened. Python quietly gives the number more room. Bray stops, because a wrong number that nobody notices does more damage than a program that quits. If you do want one of the other behaviors, you can ask for it. `visits.saturating_add(10)` stays at 255, and `visits.wrapping_add(10)` gives you the 4.

Some mistakes don't even get that far. If you write `let visits: u8 = 300;`, the compiler can see that 300 doesn't fit, and it rejects the program.

Remove the lines about the visits before you go on. The donkey would like to keep the number private.

## Mix two kinds of numbers

A sack costs 2.50. Add this to the end of `main`:

```bray
let price: r64 = 2.5;
let total: r64 = sacks * price;

std.io.print_line(f"Total: {total}");
```

Run `bray check`:

```text
error E7001: expected r64, but found i32

at src/main.bray:28:22..28:26
   |
28 |     let total: r64 = sacks * price;
   |                      ^^^^^ this expression has the incompatible type
   > help: Write `sacks as r64`. A number changes its type only where the code says so.
```

Many languages would turn `sacks` into an `r64` without telling you. Bray wants to see it in the code. Change the line to:

```bray
let total: r64 = sacks as r64 * price;
```

Run `bray run`. The new line is:

```text
Total: 12.5
```

`as` only works when nothing can get lost. Every `i32` fits into an `r64`, so this one is allowed. Try `total as i32`, and the compiler refuses, because it doesn't know what you'd like to do with the `.5`.

A price should have two decimals. After a colon, a value in a text can have options:

```bray
std.io.print_line(f"Total: {total: precision = 2}");
```

```text
Total: 12.50
```

> **Note:** An `r64` can't store every decimal number exactly. `0.1 + 0.2` gives `0.30000000000000004`, in Bray and nearly everywhere else. A real shop therefore counts its money in cents, as whole numbers. Ours gets away with it, because the donkey has never checked the books.

## Put text together

Ada's name is still part of the text that we print. Let's give it a name of its own. Add this line at the start of `main`:

```bray
let customer: string = "Ada";
```

And change the first `print_line` to use it:

```bray
std.io.print_line(f"{customer} ordered {sacks} sacks");
```

`string` is the type for text. In many languages, you'd join two strings with `+`. In Bray, you put them into an `f` text, and if you try the `+` anyway, the error says so.

There's one thing to know about these `f` texts. They keep their parts separate until somebody needs the finished text. `print_line` accepts them as they are. To keep the result as a `string`, add `.to_string()`:

```bray
let label: string = f"Oats for {customer}".to_string();

std.io.print_line(f"The label has {label.length()} characters");
```

Add those two lines to the end of `main` and run `bray run`. The new line is:

```text
The label has 12 characters
```

`length()` is a **method**, which is a function that belongs to a value. You call it with a dot after the value. It counts characters, so an `é` is one and not two.

To put a double quote into a text, write `\"`. `\n` starts a new line, and `\{` gives you a brace in an `f` text.

## Ask a question

Does Ada's order fit into the cart? Comparing two values gives you a `bool`, which is either `true` or `false`. Add this to the end of `main`:

```bray
let fits: bool = sacks <= CART_SIZE;

std.io.print_line(f"Fits into one cart: {fits}");
```

Run `bray run`. The new line is:

```text
Fits into one cart: true
```

`==` asks whether two values are equal, and `!=` whether they're different. `<`, `<=`, `>`, and `>=` compare their order. You can combine questions with `&&` (and), `||` (or), and turn one around with `!` (not). In part 4, we'll make the program act on the answers.

## Check the finished program

This is the whole program:

```bray
module app;

using std.io;

const SACK_WEIGHT: i32 = 25;

const CART_SIZE: i32 = 10;

func main()
{
    let customer: string = "Ada";
    let mut sacks: i32 = 3;

    sacks += 2;

    std.io.print_line(f"{customer} ordered {sacks} sacks");

    let weight: i32 = sacks * SACK_WEIGHT;

    std.io.print_line(f"They weigh {weight} kg");

    let waiting: i32 = 37;
    let full_carts: i32 = waiting / CART_SIZE;
    let left_over: i32 = waiting % CART_SIZE;

    std.io.print_line(f"Barn: {full_carts} full carts and {left_over} more sacks");

    let price: r64 = 2.5;
    let total: r64 = sacks as r64 * price;

    std.io.print_line(f"Total: {total: precision = 2}");

    let label: string = f"Oats for {customer}".to_string();

    std.io.print_line(f"The label has {label.length()} characters");

    let fits: bool = sacks <= CART_SIZE;

    std.io.print_line(f"Fits into one cart: {fits}");
}
```

And this is what it prints:

```text
Ada ordered 5 sacks
They weigh 125 kg
Barn: 3 full carts and 7 more sacks
Total: 12.50
The label has 12 characters
Fits into one cart: true
```

## Exercises

1. What do `7 / 2 * 2` and `7 * 2 / 2` give you? Think first, then print both.
2. Bo orders 12 sacks. How many carts does that take, if the last one doesn't have to be full? Calculate it from the number of sacks and `CART_SIZE`. Your calculation should also be right for 10 and for 20 sacks.
3. Change the type of `sacks` to `u8` and run `bray check`. Which lines does Bray complain about, and why not about the one with the price?

<details>
<summary>Solutions</summary>

**Exercise 1.** 6 and 7. Bray calculates from left to right. In the first one, `7 / 2` is 3, because the rest is dropped, and 3 times 2 is 6. The second one starts with 14, which can be divided by 2 without losing anything. When you have to divide whole numbers, do it last.

**Exercise 2.** Add almost a full cart before you divide. For 12 sacks, that's `(12 + 9) / 10`, which is 2:

```bray
let bo: i32 = 12;
let carts: i32 = (bo + CART_SIZE - 1) / CART_SIZE;
```

`bo / CART_SIZE + 1` would also be right for 12 sacks, but 10 sacks would then need two carts.

**Exercise 3.** It complains about the weight and about `fits`. Both use `sacks` together with a constant that is an `i32`, and Bray doesn't mix types. The line with the price already says `sacks as r64`, and every `u8` fits into an `r64`, too.

</details>

## Next up

You can now create values, change them on purpose, calculate with them, and turn them into text. Our `main` is also getting rather long, and it does everything by itself.

[Part 3: Write functions and state what they need](03-functions-and-contracts.md) splits it up. It also teaches the program to refuse an overloaded cart before the donkey has to.
