# Learn Bray, part 3: Write functions and state what they need

In [part 2](02-values-numbers-and-text.md), `main` did all the work. That's fine for one customer, but Bo has just walked in, and Cleo is right behind. In this part, we'll split the work into functions. Then we'll do something that most languages can't. We'll tell Bray how much the cart can carry, and it will refuse to compile a program that overloads it.

We'll keep the `deliveries` project, but start over with a much shorter `main`.

## Give a piece of work a name

Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;

const SACK_WEIGHT: i32 = 25;

const CART_SIZE: i32 = 10;

const COINS_PER_KM: i32 = 2;

func main()
{
    open_shop();
}

func open_shop()
{
    std.io.print_line("Donkey deliveries, open for business");
}
```

Run `bray run`. It prints:

```text
Donkey deliveries, open for business
```

`func` starts a function, followed by its name and the parentheses. We call it by writing the name with parentheses. Notice that `main` calls `open_shop` before the file gets to it. The order of functions in a file doesn't matter, so you can put the important ones first.

## Hand something over

A function that always does the same is of limited use. Let's give one some information to work with. Add this function to the end of the file:

```bray
func announce(pos customer: string, sacks: i32)
{
    std.io.print_line(f"{customer} ordered {sacks} sacks");
}
```

And add two calls to the end of `main`:

```bray
announce("Ada", sacks = 4);
announce("Bo", sacks = 5);
```

Run `bray run`. The new lines are:

```text
Ada ordered 4 sacks
Bo ordered 5 sacks
```

`customer` and `sacks` are the **parameters** of the function, and each one needs a type. Inside the function, they behave like a `let` without `mut`. But why do we write `sacks = 4` and not `customer = "Ada"`?

In Bray, you name what you hand over, unless the function says that you don't have to. That's what `pos` does. It's short for positional, and it means that the value may go by its place alone. Try to leave out the other name and call `announce("Ada", 4)`:

```text
error E7313: the argument for 'sacks' needs its name

at src/main.bray:15:21
   |
15 |     announce("Ada", 4);
   |                     ^ this argument has no name
   > help: write `sacks = 4`
```

With two arguments, this may look a little strict. Now imagine that you find `deliver("Ada", 4, 12, true, false)` in code that somebody wrote last year. That somebody was probably you, and you have no idea what `true` was supposed to mean. In Bray, the call tells you.

Use `pos` for the one thing that a function is about, such as the customer in `announce`. Leave it out for everything else.

## Get something back

Functions can also answer. Add this one:

```bray
func weight(pos sacks: i32) -> i32
{
    return sacks * SACK_WEIGHT;
}
```

The type after `->` says what the function gives back, and `return` does it. Use it at the end of `main`:

```bray
std.io.print_line(f"Ada's sacks weigh {weight(4)} kg");
```

Run `bray run`. The new line is:

```text
Ada's sacks weigh 100 kg
```

If you know Ruby or Rust, you may be used to functions that return their last line by themselves. Bray wants the `return`. Without it, the function reaches its end with nothing to give you, and the compiler tells you so:

```text
error E7121: 'weight' can reach the end of its body without returning i32
```

A function without `->`, like `announce`, gives nothing back and needs no `return`. And if you call `weight(4);` and do nothing with the answer, you'll get a warning. You asked a question and walked away.

### Leave something out

A delivery costs two coins for each sack and kilometer. Some customers add a tip, but most don't:

```bray
func price(pos sacks: i32, distance: i32, tip: i32 = 0) -> i32
{
    return sacks * distance * COINS_PER_KM + tip;
}
```

The `= 0` is a default. If a call says nothing about the tip, it's zero. Add two calls to `main`:

```bray
std.io.print_line(f"Ada pays {price(4, distance = 3)}");
std.io.print_line(f"Bo pays {price(5, distance = 1, tip = 3)}");
```

Run `bray run`. The new lines are:

```text
Ada pays 24
Bo pays 13
```

Since the arguments have names, you can also write them in a different order. `price(5, tip = 3, distance = 1)` is the same call.

## Say what a function needs

Now to the cart. It holds ten sacks. Let's write a function that loads it:

```bray
func load(pos sacks: i32)
{
    std.io.print_line(f"Loaded {sacks} sacks");
}
```

Nothing keeps us from calling `load(12)`. In most languages, you'd deal with that in one of two ways. You could write a comment that says "at most 10 sacks, please", and hope. Or you could check the number inside the function and report an error while the program runs. Then somebody has to handle that error, preferably not the donkey.

Bray has a third way. The function can state what it needs. Add a line to it:

```bray
func load(pos sacks: i32)
    requires(sacks <= CART_SIZE)
{
    std.io.print_line(f"Loaded {sacks} sacks");
}
```

And load the cart at the end of `main`:

```bray
load(12);
```

Run `bray check`:

```text
error E7149: cannot establish call requirement `(12 <= 10)`

at src/main.bray:23:5..23:12
   |
23 |     load(12);
   |     ^^^^^^^^ the required condition is not established here
   > help: establish the condition first, for example with a branch or an assertion, or require it in the enclosing declaration
```

Two more lines tell you where the requirement comes from. We'll leave them out here. What matters is the first line. 12 would have to be at most 10, and it isn't.

Nothing has been loaded, because the program never ran. `requires` is part of what the function looks like from the outside, just like its parameters, and a call that doesn't meet it doesn't compile. It's called a **contract**. The caller has to do their part, and the function can rely on it.

The compiler doesn't need to see a plain number for this. It follows your calculations. Replace `load(12);` with:

```bray
let ada: i32 = 4;
let bo: i32 = 5;

load(ada + bo);
```

Run `bray run`. Nine sacks fit, so the new line is:

```text
Loaded 9 sacks
```

Now change `bo` to `7` and run `bray check` again:

```text
error E7149: cannot establish call requirement `((ada + bo) <= 10)`
```

Bo has ordered too much, and Bray has done the math. Change the number back to `5`.

## Promise something in return

Cleo's order comes from a function. For now, it always gives the same answer:

```bray
func order_from_cleo() -> i32
{
    return 6;
}
```

Load it at the end of `main`, on the next trip:

```bray
load(order_from_cleo());
```

Six sacks are fine, aren't they? Run `bray check`:

```text
error E7149: cannot establish call requirement `(order_from_cleo() <= 10)`
```

The compiler doesn't look inside `order_from_cleo` to find out what it returns. It only reads the first line, which says `-> i32`. That could be any number up to 2 billion.

That may seem lazy, but there's a good reason for it. Tomorrow, somebody could change the 6 to 60. If `main` had relied on the 6, it would now break, even though nobody touched it. So a caller may only rely on what a function promises. If Cleo never orders more than a cart can hold, the function should say so:

```bray
func order_from_cleo() -> i32
    ensures(result <= CART_SIZE)
{
    return 6;
}
```

`ensures` is the other half of a contract. `requires` is what a function needs, and `ensures` is what it promises. `result` stands for the value that it returns.

Run `bray run`. The new line is:

```text
Loaded 6 sacks
```

And what if the function doesn't keep its promise? Change the `6` to `60` and run `bray check`:

```text
error E7135: cannot verify this postcondition

at src/main.bray:58:13..58:31
   |
58 |     ensures(result <= CART_SIZE)
   |             ^^^^^^^^^^^^^^^^^^^ this contract is not verified
```

This time, the error is in `order_from_cleo`, where the mistake is, and not in `main`, which did nothing wrong. Change the number back to `6`.

You don't have to write contracts. Most functions don't need one, and `announce` is happy with any number. But when you catch yourself writing a comment such as "must not be more than 10", write `requires` instead. Nobody has to read it, and it still works.

There's one question left. What about a number that nobody can promise, because a customer types it in while the program runs? Then the program has to look at it first and decide what to do. That's what part 4 is about.

## Check the finished program

This is the whole program:

```bray
module app;

using std.io;

const SACK_WEIGHT: i32 = 25;

const CART_SIZE: i32 = 10;

const COINS_PER_KM: i32 = 2;

func main()
{
    open_shop();

    announce("Ada", sacks = 4);
    announce("Bo", sacks = 5);

    std.io.print_line(f"Ada's sacks weigh {weight(4)} kg");

    std.io.print_line(f"Ada pays {price(4, distance = 3)}");
    std.io.print_line(f"Bo pays {price(5, distance = 1, tip = 3)}");

    let ada: i32 = 4;
    let bo: i32 = 5;

    load(ada + bo);

    load(order_from_cleo());
}

func open_shop()
{
    std.io.print_line("Donkey deliveries, open for business");
}

func announce(pos customer: string, sacks: i32)
{
    std.io.print_line(f"{customer} ordered {sacks} sacks");
}

func weight(pos sacks: i32) -> i32
{
    return sacks * SACK_WEIGHT;
}

func price(pos sacks: i32, distance: i32, tip: i32 = 0) -> i32
{
    return sacks * distance * COINS_PER_KM + tip;
}

func load(pos sacks: i32)
    requires(sacks <= CART_SIZE)
{
    std.io.print_line(f"Loaded {sacks} sacks");
}

func order_from_cleo() -> i32
    ensures(result <= CART_SIZE)
{
    return 6;
}
```

And this is what it prints:

```text
Donkey deliveries, open for business
Ada ordered 4 sacks
Bo ordered 5 sacks
Ada's sacks weigh 100 kg
Ada pays 24
Bo pays 13
Loaded 9 sacks
Loaded 6 sacks
```

## Exercises

1. Write a function `carts_needed` that takes a number of sacks and returns how many carts they fill, where the last one may be half empty. You've already solved the calculation in part 2.
2. `load(-3)` compiles. The donkey would like to know how that works. Change the contract of `load`, so that it only accepts at least one sack. Then fix what breaks.
3. Try `sacks += 1;` inside `weight`. Why does Bray refuse? Find a way to make it work, and then decide whether you'd want to.

<details>
<summary>Solutions</summary>

**Exercise 1.**

```bray
func carts_needed(pos sacks: i32) -> i32
{
    return (sacks + CART_SIZE - 1) / CART_SIZE;
}
```

`sacks` is what the function is about, so it's `pos`.

**Exercise 2.** -3 is less than 10, and that's all that the contract asked for. A contract says exactly what you wrote, and not what you meant. The donkey finds this relatable. A function can need several things:

```bray
func load(pos sacks: i32)
    requires(sacks >= 1, sacks <= CART_SIZE)
{
    std.io.print_line(f"Loaded {sacks} sacks");
}
```

Now Cleo's order is rejected again. `order_from_cleo` promises at most ten sacks, but it never said that it wouldn't return -3. It has to promise that as well:

```bray
func order_from_cleo() -> i32
    ensures(result >= 1, result <= CART_SIZE)
{
    return 6;
}
```

**Exercise 3.** A parameter can't change, just like a `let` without `mut`. With `pos mut sacks: i32`, it can. The function then changes its own number, and the one that the caller handed over stays the same. That's allowed, but it makes the function harder to read, because `sacks` suddenly means two different things. A new name for the new number is usually better.

</details>

## Next up

You can split a program into functions, name what you hand over, and write down what a function needs and promises. And you've seen Bray reject a cart that nobody had loaded yet.

[Part 4: Make decisions and repeat things](04-decisions-and-loops.md) teaches the program to react to numbers that nobody has promised anything about. It also sends the donkey back and forth until the barn is empty, which wasn't the donkey's idea.
