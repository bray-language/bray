# Learn Bray, part 4: Make decisions and repeat things

In [part 3](03-functions-and-contracts.md), we told Bray that a cart holds ten sacks, and it rejected every call that couldn't prove that it fits. That works as long as we know the number. Real customers don't announce their orders in advance, so the program has to look at a number and decide what to do with it.

In this part, we'll do exactly that, and we'll also learn how to do the same thing many times. The donkey considers the second half unnecessary.

We'll keep the `deliveries` project and start over with a new `main`.

## Do something only if

Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;

const CART_SIZE: i32 = 10;

func main()
{
    send(4);
    send(0);
    send(12);
}

func send(pos sacks: i32)
{
    if sacks == 0
    {
        std.io.print_line("Nothing to do");
    }
    else if sacks > CART_SIZE
    {
        std.io.print_line(f"{sacks} sacks are too many");
    }
    else
    {
        std.io.print_line(f"Off we go with {sacks} sacks");
    }
}
```

Run `bray run`. It prints:

```text
Off we go with 4 sacks
Nothing to do
12 sacks are too many
```

Bray goes through the conditions from top to bottom and takes the first one that's true. If none of them is, it takes the `else`. You can have as many `else if` branches as you like, and you can leave out the `else`.

The condition needs no parentheses, but the braces are always needed, even around a single line. Some languages let you leave them out. Every one of them has a famous bug where somebody added a second line and wondered why it always ran.

A condition has to be a `bool`. Many languages also accept a number here and treat 0 as false. Try it. Change the first condition to `if sacks` and run `bray check`:

```text
error E7001: expected bool, but found i32

at src/main.bray:16:8..16:12
   |
16 |     if sacks
   |        ^^^^^ this expression has the incompatible type
   > help: A number is neither true nor false. Compare it, as in `count != 0`.
```

That's a philosophical position, but also a practical one. `if sacks == 0` says what you mean, and `if sacks` leaves it to the reader. Change it back.

## Let the compiler check your decisions

Now let's bring back the `load` function with its contract. Add it to the end of the file:

```bray
func load(pos sacks: i32)
    requires(sacks >= 1, sacks <= CART_SIZE)
{
    std.io.print_line(f"Loaded {sacks} sacks");
}
```

A `requires` can list several conditions, and all of them have to be true. Use the function in `send`. Replace the line that prints `Off we go` with:

```bray
load(sacks);
```

We've dealt with zero, and we've dealt with more than ten. What's left fits into the cart. Run `bray check`:

```text
error E7149: cannot establish call requirement `(sacks >= 1)`

at src/main.bray:26:9..26:19
   |
26 |         load(sacks);
   |         ^^^^^^^^^^^ the required condition is not established here
   > help: establish the condition first, for example with a branch or an assertion, or require it in the enclosing declaration
```

It doesn't complain about the ten. In the `else` branch, `sacks > CART_SIZE` is false, so Bray knows that there are at most ten sacks. What it can't prove is that there's at least one. But we've excluded zero, haven't we?

We have, and we've forgotten about everything below it. Somebody could order -3 sacks. In most languages, this program would run, and the donkey would set off with a cart full of debt. Change the first condition:

```bray
if sacks < 1
```

Run `bray run`:

```text
Loaded 4 sacks
Nothing to do
12 sacks are too many
```

Notice what happened here. We didn't write a proof. We wrote an ordinary `if`, and Bray read along. Whenever a contract rejects a number, the answer is usually the decision that you had forgotten to make.

## Repeat something while it's needed

There are 37 sacks in the barn. That's three full carts and one with seven sacks. We could write four calls, but the donkey would like us to stay flexible. Add this function:

```bray
func clear_barn(pos sacks: i32)
{
    let mut waiting: i32 = sacks;

    while waiting > CART_SIZE
    {
        load(CART_SIZE);

        waiting -= CART_SIZE;
    }

    if waiting > 0
    {
        load(waiting);
    }
}
```

Call it at the end of `main`:

```bray
clear_barn(37);
```

Run `bray run`. The new lines are:

```text
Loaded 10 sacks
Loaded 10 sacks
Loaded 10 sacks
Loaded 7 sacks
```

`while` checks its condition and runs the block if it's true. Then it checks again. When the condition is false, the program goes on below the block. After the loop, at most ten sacks are waiting, and Bray knows that, too. That's why the last `load(waiting)` is fine.

> **Note:** If you forget the line that changes `waiting`, the condition stays true forever, and so does the loop. Bray won't stop you, because some programs are supposed to run until somebody turns them off. Press Ctrl and C in the terminal to end yours.

## Do something a number of times

When you know how often you want to repeat something, use `for`. Add this to the end of `main`:

```bray
for trip in 1..4
{
    std.io.print_line(f"Trip {trip}");
}
```

Run `bray run`. The new lines are:

```text
Trip 1
Trip 2
Trip 3
```

`1..4` is a **range**. It starts at 1 and ends before 4. The first number is part of it, and the last one isn't. That's the same as in Python's `range(1, 4)`. It looks odd when you count trips, but it makes sense as soon as you count positions, which start at 0. `0..10` has ten numbers, and `0..length` ends where it should.

`trip` gets a new value each time, and you can't change it inside the loop. If you don't need the number, write `_` instead:

```bray
for _ in 0..3
{
    // Do something three times.
}
```

You'll use `for` much more often for going through the elements of a list. We'll do that in part 10.

### Leave a loop early

Sometimes you're done before the loop is. `break` leaves the loop, and `continue` skips the rest of the block and goes on with the next round. Add this function:

```bray
func walk(pos kilometers: i32)
{
    for kilometer in 1..kilometers + 1
    {
        if kilometer == 2
        {
            continue;
        }

        if kilometer == 5
        {
            std.io.print_line("The donkey has had enough");

            break;
        }

        std.io.print_line(f"Kilometer {kilometer}");
    }
}
```

And call it at the end of `main`:

```bray
walk(8);
```

Run `bray run`. The new lines are:

```text
Kilometer 1
Kilometer 3
Kilometer 4
The donkey has had enough
```

`return` works in a loop as well. It leaves the whole function. There's also `loop`, which repeats its block without any condition. You leave it with `break` or `return`.

## Choose a value

`Loaded 1 sacks` isn't proper English. We need one word for a single sack and another one for the rest. You could create a variable and change it in an `if`, but there's a better way. An `if` can have a value. Replace the body of `load`, so that the function looks like this:

```bray
func load(pos sacks: i32)
    requires(sacks >= 1, sacks <= CART_SIZE)
{
    let word: string = if sacks == 1
    {
        yield "sack";
    }
    else
    {
        yield "sacks";
    };

    std.io.print_line(f"Loaded {sacks} {word}");
}
```

Then add a call at the end of `main`:

```bray
send(1);
```

Run `bray run`. The new line is:

```text
Loaded 1 sack
```

`yield` hands a value to whoever asked for it. Here, that's the `let` in front of the `if`. Remember the difference between the two. `return` leaves the function, and `yield` only leaves the block. The semicolon after the last brace belongs to the `let`.

Many languages have a short form for this, such as `sacks == 1 ? "sack" : "sacks"`. Bray doesn't. It takes more lines, but you'll never have to read one of those with three question marks in it.

You also can't forget a case. Remove the `else` with its block, and Bray reports that this expression "can end without a value". Somebody asked for a word, and they'll get one.

### Know where a name ends

A name that you create inside a block exists only until the closing brace. That's true for every block, whether it belongs to a function, an `if`, or a loop. If you need a value after the block, create it before, or let the block `yield` it.

You also can't use the same name twice while the first one still exists, not even in an inner block. In some languages, that creates a second variable with the same name, and you spend an evening finding out which one you've changed.

## Check the finished program

This is the whole program:

```bray
module app;

using std.io;

const CART_SIZE: i32 = 10;

func main()
{
    send(4);
    send(0);
    send(12);

    clear_barn(37);

    for trip in 1..4
    {
        std.io.print_line(f"Trip {trip}");
    }

    walk(8);

    send(1);
}

func send(pos sacks: i32)
{
    if sacks < 1
    {
        std.io.print_line("Nothing to do");
    }
    else if sacks > CART_SIZE
    {
        std.io.print_line(f"{sacks} sacks are too many");
    }
    else
    {
        load(sacks);
    }
}

func load(pos sacks: i32)
    requires(sacks >= 1, sacks <= CART_SIZE)
{
    let word: string = if sacks == 1
    {
        yield "sack";
    }
    else
    {
        yield "sacks";
    };

    std.io.print_line(f"Loaded {sacks} {word}");
}

func clear_barn(pos sacks: i32)
{
    let mut waiting: i32 = sacks;

    while waiting > CART_SIZE
    {
        load(CART_SIZE);

        waiting -= CART_SIZE;
    }

    if waiting > 0
    {
        load(waiting);
    }
}

func walk(pos kilometers: i32)
{
    for kilometer in 1..kilometers + 1
    {
        if kilometer == 2
        {
            continue;
        }

        if kilometer == 5
        {
            std.io.print_line("The donkey has had enough");

            break;
        }

        std.io.print_line(f"Kilometer {kilometer}");
    }
}
```

And this is what it prints:

```text
Loaded 4 sacks
Nothing to do
12 sacks are too many
Loaded 10 sacks
Loaded 10 sacks
Loaded 10 sacks
Loaded 7 sacks
Trip 1
Trip 2
Trip 3
Kilometer 1
Kilometer 3
Kilometer 4
The donkey has had enough
Loaded 1 sack
```

## Exercises

1. The donkey walks 15 kilometers. Every third kilometer, it stops. Every fifth kilometer, it eats. If both are true, it does both. Print one line for each kilometer, with `stop`, `eat`, `stop and eat`, or only the number.
2. Write a function that adds up all numbers from 1 to 100. Can you do it without a `mut` outside of the loop?
3. Change `while waiting > CART_SIZE` in `clear_barn` to `while waiting > 0` and remove the `if` below the loop. What does Bray say, and why is it right?

<details>
<summary>Solutions</summary>

**Exercise 1.** The remainder of a division tells you whether a number can be divided without a rest. Check for both first. If you check for the third kilometer first, the 15 never gets any further:

```bray
for kilometer in 1..16
{
    if kilometer % 3 == 0 && kilometer % 5 == 0
    {
        std.io.print_line("stop and eat");
    }
    else if kilometer % 3 == 0
    {
        std.io.print_line("stop");
    }
    else if kilometer % 5 == 0
    {
        std.io.print_line("eat");
    }
    else
    {
        std.io.print_line(kilometer);
    }
}
```

Yes, this is FizzBuzz. It was time that somebody gave it a purpose.

**Exercise 2.** The result is 5050:

```bray
func add_up() -> i32
{
    let mut total: i32 = 0;

    for number in 1..101
    {
        total += number;
    }

    return total;
}
```

With a loop, you need the `mut`, because `total` has to survive from one round to the next, and a name inside the loop ends with each round. If you remembered that `100 * 101 / 2` gives the same result, you need neither a loop nor a `mut`. Your math teacher would be proud.

**Exercise 3.** `load(CART_SIZE)` still compiles, because a full cart is fine. But with 7 sacks left, the program loads 10, and `waiting` ends up at -3. Bray says nothing, and that's the point of this exercise. The contract of `load` is about the cart, and no cart was overloaded. Nobody wrote down that you can't load more sacks than there are. A contract only catches the mistakes that it knows about.

</details>

## Next up

Your programs can now make decisions, repeat things, and stop when they've had enough.

[Part 5: Describe things with structs](05-structs-and-methods.md) is about the orders themselves. A customer, a product, and a number belong together, and it's time that the program knew.
