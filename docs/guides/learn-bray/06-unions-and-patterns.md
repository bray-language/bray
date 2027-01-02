# Learn Bray, part 6: Choose between cases with unions

At the end of [part 5](05-structs-and-methods.md), a delivery had goods, and the goods were a `string`. That's how most programs start. It works until someone types `"Oats"` instead of `"oats"`, someone else types `"hey"` instead of `"hay"`, and the donkey stands in front of a customer with an empty cart and a typo.

We sell a short list of things, and the program should know the list. In this part, we'll write it down, and then we'll let the compiler make sure that we never forget anything that's on it.

We'll continue with the program from part 5.

## Name the cases

Add this type above `Delivery`:

```bray
union Goods
{
    Oats;
    Hay;
}
```

A `union` lists the cases that a value can be. Each one is called a **variant**. A value of the type `Goods` is either `Oats` or `Hay`. It can't be both, and it can't be anything else.

If you know enums from another language, that's what this is so far. It'll be able to do more in a few minutes.

Now use it in `Delivery`. Replace the field `goods`:

```bray
goods: Goods = Goods.Oats;
```

And in `main`, change the line in Bo's delivery:

```bray
goods = Goods.Hay,
```

There are no quotes, because this isn't text anymore. If you write `Goods.Hey`, the compiler tells you that it can't find it. That's the typo problem solved.

But we've caused a new one. Run `bray check`:

```text
error E7319: app.Goods doesn't implement core.format.Format<std.io.PrintSink>, which is needed here

at src/main.bray:55:5..55:84
   |
55 |     std.io.print_line(f"{first.customer} gets {first.sacks} sacks of {first.goods}");
   |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ selection fails here
   > help: Implement the trait for this type. An implementation with a `with(...)` clause only counts where its conditions hold.
```

There's a second error for the line that prints Bo's delivery. Both say that `Goods` doesn't implement something called `Format`. In plain words, `print_line` has no idea what `Goods` look like as text. We know that `Oats` should be `oats`, but nobody has told the program. So let's tell it.

## Decide with match

Add a method to `Goods`. A union can have methods, just like a struct:

```bray
union Goods
{
    Oats;
    Hay;

    func name() -> string
    {
        return match self
        {
            case Oats { yield "oats"; }
            case Hay { yield "hay"; }
        };
    }
}
```

`match` looks at a value and picks the case that fits. Only the block of that case runs. Here, each block uses `yield` to hand over a text, like the `if` with a value in part 4, and the whole `match` becomes the result of the method. Inside the cases, you can write `Oats` instead of `Goods.Oats`, because Bray knows what `self` is.

If you know `switch` from C or JavaScript, you may be looking for the `break`. There is none. A case ends where its block ends, and it never falls into the next one.

In the two lines of `main` that print the goods, call the method:

```bray
std.io.print_line(f"{first.customer} gets {first.sacks} sacks of {first.goods.name()}");
```

```bray
std.io.print_line(f"{second.customer} gets {second.sacks} sacks of {second.goods.name()}");
```

Run `bray run`. It prints the same as before. That may seem like a lot of work for no visible change, but the program knows something now that it didn't know before. Let's use it.

A sack of hay isn't as heavy as a sack of oats. Add another method below `name`:

```bray
func sack_weight() -> i32
{
    return match self
    {
        case Oats { yield 25; }
        case Hay { yield 15; }
    };
}
```

Use it in the `weight` method of `Delivery`:

```bray
func weight() -> i32
{
    return self.sacks * self.goods.sack_weight();
}
```

The constant `SACK_WEIGHT` isn't needed anymore, so delete it. Then add a line to the end of `main`:

```bray
std.io.print_line(f"Bo's hay weighs {second.weight()} kg");
```

Run `bray run`. The new line is:

```text
Bo's hay weighs 60 kg
```

## Add a case and see what happens

Business is good, and we start to sell carrots. Add a variant to the union:

```bray
Carrots;
```

Put it below `Hay`, and run `bray check`:

```text
error E7023: match coverage is incomplete: app.Goods is missing variant 'Carrots'

at src/main.bray:13:16..17:9
   |
13 |         return match self
   |                ^^^^^^^^^^
14 |         {
   |         ^
15 |             case Oats { yield "oats"; }
   |             ^^^^^^^^^^^^^^^^^^^^^^^^^^^
16 |             case Hay { yield "hay"; }
   |             ^^^^^^^^^^^^^^^^^^^^^^^^^
17 |         };
   |         ^ match coverage checked here
```

That's the first of two errors. The other one is the same for `sack_weight`.

This is the best thing about `match`. We didn't tell the compiler where goods are used in our program. It went through all of it and gave us the list of places where somebody has to decide something about carrots. In this program, we'd have found both without help. In a program with two hundred files, this is the difference between an afternoon and a bug report.

Add the cases:

```bray
case Carrots { yield "carrots"; }
```

```bray
case Carrots { yield 20; }
```

Each one goes below the case for `Hay`. Now `bray check` is happy again.

> **Note:** You can write `case _` for everything that you haven't listed. It's useful when you match numbers or text, because nobody can list all of them. For a union, think twice. With `case _`, the next variant that somebody adds ends up there without a word, and you've switched off the part that helps you.

## Let a case carry something

Now and then, a customer wants something that isn't on the list. Cleo once ordered a rope. We don't want a variant for every strange wish, but we'd like to know what it was. A variant can carry values. Add one more below `Carrots`:

```bray
Other(pos name: string);
```

This is where unions leave the enums of many other languages behind. `Other` always comes with a text, and the three other variants never do. You can't have hay with a leftover text from somewhere, and you can't have `Other` without saying what it is.

Bray will ask you about `Other` in two places again. Here's the case for `name`:

```bray
case Other(name) { yield name; }
```

And here's the one for `sack_weight`:

```bray
case Other(_) { yield 10; }
```

In the first one, `name` is a new name for the text that this value carries. It exists only in this block. Such a description of what a value may look like is called a **pattern**. In the second one, we don't care about the text, and `_` says so. We also don't know what a rope weighs. Ten kilograms is a guess, and we'll deal with that in the next part.

> **Note:** The name of the value in `Other` and the name of the method are both `name`, and that's fine. You reach one in a pattern and the other one with a dot. Inside the case, `name` means the text.

Add a delivery for Cleo to the end of `main`:

```bray
let third: Delivery =
{
    customer = "Cleo",
    goods = Goods.Other("rope"),
    sacks = 1,
};

std.io.print_line(f"{third.customer} gets {third.goods.name()}");
```

Run `bray run`. The new line is:

```text
Cleo gets rope
```

## Ask about a single case

Sometimes you only want to know one thing, and a `match` with four cases is more than you need. For a yes or no, use `matches`:

```bray
if second.goods matches Hay
{
    std.io.print_line("Bo needs the wide cart");
}
```

If you also want what's inside, use `if let` with a pattern:

```bray
if let Other(wish) = third.goods
{
    std.io.print_line(f"Ask Cleo about the {wish}");
}
```

The block runs only if the pattern fits, and then `wish` is the text. Both of them go to the end of `main`. Run `bray run`. The new lines are:

```text
Bo needs the wide cart
Ask Cleo about the rope
```

There's no way to get at the text without checking that this is an `Other` in the first place. In languages where you can ask for it anyway, you'll do so one day, and you'll get nothing, or something that was meant for somebody else.

## Match other things

`match` isn't only for unions. It works with numbers and text, too, and one case can list several values with `|` between them. Add this function to the end of the file:

```bray
func describe(pos sacks: i32) -> string
{
    return match sacks
    {
        case 0 { yield "nothing"; }
        case 1 | 2 | 3 { yield "a small order"; }
        case _ { yield "a large order"; }
    };
}
```

And call it at the end of `main`:

```bray
std.io.print_line(f"Ada has {describe(first.sacks)}");
```

Run `bray run`. The new line is:

```text
Ada has a large order
```

Here, `case _` is right where it belongs. There are more than four billion different values of `i32`, and the donkey doesn't have all day. If you want to check for a range, such as everything above ten, `if` and `else if` are the better tools.

## Check the finished program

This is the whole program:

```bray
module app;

using std.io;

union Goods
{
    Oats;
    Hay;
    Carrots;
    Other(pos name: string);

    func name() -> string
    {
        return match self
        {
            case Oats { yield "oats"; }
            case Hay { yield "hay"; }
            case Carrots { yield "carrots"; }
            case Other(name) { yield name; }
        };
    }

    func sack_weight() -> i32
    {
        return match self
        {
            case Oats { yield 25; }
            case Hay { yield 15; }
            case Carrots { yield 20; }
            case Other(_) { yield 10; }
        };
    }
}

struct Delivery
{
    customer: string;
    goods: Goods = Goods.Oats;
    mut sacks: i32;

    func weight() -> i32
    {
        return self.sacks * self.goods.sack_weight();
    }

    mut func add(pos more: i32)
    {
        self.sacks += more;
    }
}

const CART_SIZE: i32 = 10;

struct Cart
    requires(self.loaded <= CART_SIZE)
{
    mut loaded: i32 = 0;

    mut func load(pos sacks: i32)
        requires(sacks <= CART_SIZE - self.loaded)
        ensures(self.loaded == old.self.loaded + sacks)
    {
        self.loaded += sacks;
    }
}

func main()
{
    let mut first: Delivery =
    {
        customer = "Ada",
        sacks = 3,
    };

    first.add(2);

    std.io.print_line(f"{first.customer} gets {first.sacks} sacks of {first.goods.name()}");

    std.io.print_line(f"That's {first.weight()} kg");

    let second: Delivery =
    {
        customer = "Bo",
        goods = Goods.Hay,
        sacks = 4,
    };

    std.io.print_line(f"{second.customer} gets {second.sacks} sacks of {second.goods.name()}");

    let mut cart: Cart = {};

    cart.load(4);
    cart.load(5);

    std.io.print_line(f"On the cart: {cart.loaded} sacks");

    std.io.print_line(f"Bo's hay weighs {second.weight()} kg");

    let third: Delivery =
    {
        customer = "Cleo",
        goods = Goods.Other("rope"),
        sacks = 1,
    };

    std.io.print_line(f"{third.customer} gets {third.goods.name()}");

    if second.goods matches Hay
    {
        std.io.print_line("Bo needs the wide cart");
    }

    if let Other(wish) = third.goods
    {
        std.io.print_line(f"Ask Cleo about the {wish}");
    }

    std.io.print_line(f"Ada has {describe(first.sacks)}");
}

func describe(pos sacks: i32) -> string
{
    return match sacks
    {
        case 0 { yield "nothing"; }
        case 1 | 2 | 3 { yield "a small order"; }
        case _ { yield "a large order"; }
    };
}
```

And this is what it prints:

```text
Ada gets 5 sacks of oats
That's 125 kg
Bo gets 4 sacks of hay
On the cart: 9 sacks
Bo's hay weighs 60 kg
Cleo gets rope
Bo needs the wide cart
Ask Cleo about the rope
Ada has a large order
```

## Exercises

1. Give `Goods` a method `is_food`. Oats, hay, and carrots are food, and everything else isn't. Can you write it with only two cases and without `_` as a case of its own?
2. Write a union `Weather` with the variants `Sunny`, `Rain` with a number of millimeters, and `Snow`. Write a function that returns how many kilometers the donkey is willing to walk in it.
3. A delivery is waiting, on its way, or done. When it's done, we want to know who signed for it. Write a type for that. Why is it better than a struct with a `string` for the status and a second one for the name?

<details>
<summary>Solutions</summary>

**Exercise 1.** List all three food variants in one case:

```bray
func is_food() -> bool
{
    return match self
    {
        case Oats | Hay | Carrots { yield true; }
        case Other(_) { yield false; }
    };
}
```

You could also write `return !(self matches Other(_));`. It's shorter. But when you start to sell saddles, it'll claim that they're food, and the compiler won't ask you about it.

**Exercise 2.** The numbers are up to you and the donkey:

```bray
union Weather
{
    Sunny;
    Rain(pos millimeters: i32);
    Snow;
}

func distance(pos weather: Weather) -> i32
{
    return match weather
    {
        case Sunny { yield 12; }
        case Rain(millimeters)
        {
            yield if millimeters < 5
            {
                yield 6;
            }
            else
            {
                yield 0;
            };
        }
        case Snow { yield 3; }
    };
}
```

**Exercise 3.** Only the last variant needs the name, so only the last variant has it:

```bray
union Status
{
    Waiting;
    OnTheWay;
    Done(pos signed_by: string);
}
```

With a struct and two texts, you could have a delivery that's waiting and already signed, or one that's done and signed by nobody. You'd have to check for that everywhere. With the union, you can't even write it down.

</details>

## Next up

The program now knows what we sell, and it complains when we forget a part of it.

But it still makes up the weight of a rope, and it believes everything that it's told. [Part 7: Deal with missing values and errors](07-missing-values-and-errors.md) teaches it to say "I don't know", and to say "that's wrong" without falling over.
