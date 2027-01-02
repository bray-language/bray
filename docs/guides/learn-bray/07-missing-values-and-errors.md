# Learn Bray, part 7: Deal with missing values and errors

In [part 6](06-unions-and-patterns.md), we claimed that a rope weighs ten kilograms. We had no idea. We needed a number to please the compiler, and we invented one.

Every program has to deal with things that it doesn't know and with things that go wrong. Many languages let you forget about both, and remind you later, in the middle of the night. In this part, we'll look at how Bray makes them visible. At the end, our program will read orders as text, and it'll survive the bad ones.

We'll continue with the program from part 6.

## Say that there's nothing

Everything that we sell has a price, except for the strange wishes. For those, we have to ask. Add a method to `Goods`, below `sack_weight`:

```bray
func price() -> i32?
{
    return match self
    {
        case Oats { yield 3; }
        case Hay { yield 2; }
        case Carrots { yield 4; }
        case Other(_) { yield none; }
    };
}
```

The question mark after `i32` changes the type. An `i32?` is either a number or nothing at all, and `none` is the nothing.

If you know `null`, `nil`, `None`, or `undefined`, you know the idea. The difference is that in Bray, a plain `i32` or `string` is never missing. Only types with a question mark can be, so you can see it, and so can the compiler. Let's find out what it does with that knowledge. Add this to the end of `main`:

```bray
std.io.print_line(first.goods.price() * first.sacks);
```

Run `bray check`:

```text
error E7001: expected i32, but found i32?

at src/main.bray:131:23..131:41
    |
131 |     std.io.print_line(first.goods.price() * first.sacks);
    |                       ^^^^^^^^^^^^^^^^^^^ this expression has the incompatible type
    > help: The value can be absent. Use the present one, as in `if let ?present = value { ... }`.
```

You can't calculate with something that may not be there. In other languages, this line compiles, and it works until Cleo orders a rope. The person who invented `null` later called it his billion-dollar mistake. This is the line that he was talking about.

## Look before you use it

The help shows the way out. We've already used `if let` to look into a variant, and it works here as well. Replace the line with:

```bray
if let ?price = first.goods.price()
{
    std.io.print_line(f"Ada pays {price * first.sacks}");
}
```

The pattern `?price` fits if there's a value, and then `price` is a plain `i32` without a question mark. Run `bray run`. The new line is:

```text
Ada pays 15
```

When you need to handle both cases, use `match`. Let's put that into a function of its own, because we'd like to do this for every delivery. First, add a method to `Delivery` below `weight`:

```bray
func total() -> i32?
{
    let price: i32 = self.goods.price()?;

    return price * self.sacks;
}
```

There's a question mark at the end of the call this time. It means "give me the value, and if there is none, we're done here". When `price()` returns `none`, `total` returns `none` right away, and the multiplication never happens. That only works because `total` itself returns an `i32?`. If you write this `?` in a function that promises a plain `i32`, the compiler rejects it, because it would have nothing to return.

Now add a function to the end of the file:

```bray
func print_bill(pos delivery: Delivery)
{
    match delivery.total()
    {
        case ?total { std.io.print_line(f"{delivery.customer} pays {total}"); }
        case none { std.io.print_line(f"We have to ask about the price for {delivery.customer}"); }
    }
}
```

Replace the `if let` at the end of `main` with:

```bray
print_bill(first);
print_bill(second);
print_bill(third);
```

Run `bray run`. The new lines are:

```text
Ada pays 15
Bo pays 8
We have to ask about the price for Cleo
```

Nobody had to invent a price.

## Read a number that may not be one

"Nothing" is a good answer to "what does this cost?". It's a bad answer to "why didn't this work?". When something goes wrong, we'd like to know what.

So far, all orders have been part of the code. In the real world, they arrive as text, and text can say anything. Bray can turn text into a number with `i32.parse`. Text and number functions live in modules of their own, so add two lines at the top, above `using std.io;`:

```bray
using core.numeric;
using core.string;
```

`core` is the part of the library that doesn't need an operating system. Now add a function to the end of the file:

```bray
func read_sacks(pos text: string) -> i32
{
    return i32.parse(&text);
}
```

The `&` lends the text to `parse`, so that it can look at it. Part 9 is all about that. Run `bray check`:

```text
error E7001: expected i32, but found Result<i32, core.numeric.ParseError>

at src/main.bray:166:12..166:27
    |
166 |     return i32.parse(&text);
    |            ^^^^^^^^^^^^^^^^ this expression has the incompatible type
    > help: The value can be an error. Write `try` before it to pass the error on, or handle both cases with `match`.
```

We wanted a number, and we've got a `Result`. That's a union from the library, and it has two variants. `Ok` carries the value that you wanted, and `Error` carries the reason why you can't have it. The type between the angle brackets says what's in each of them. Here, it's an `i32` if it worked, and a `ParseError` if it didn't.

There are no exceptions in Bray. A function that can fail says so in its type, and whoever calls it can see that. You don't have to read the documentation to find out what may fly past you.

## Name what can go wrong

`ParseError` knows that a text wasn't a number, but it doesn't know anything about deliveries. Let's make our own list of things that can be wrong with an order. Add a union above `main`:

```bray
union LineError
{
    Incomplete;
    NotANumber(pos text: string);
}
```

Then replace `read_sacks`:

```bray
func read_sacks(pos text: string) -> Result<i32, LineError>
{
    if let Ok(sacks) = i32.parse(&text)
    {
        return Ok(sacks);
    }

    return Error(NotANumber(text));
}
```

If the text is a number, we pass it on. If not, we return our own error, and we put the text into it. Whoever gets this error can tell the customer what was wrong instead of shrugging.

## Take a line apart

An order looks like this: `Ada, oats, 3`. We need to cut it at the commas. Add these two functions to the end of the file:

```bray
func split_line(pos line: string) -> (string, string, string)?
{
    let (customer, rest) = line.split_first(",")?;
    let (goods, sacks) = rest.split_first(",")?;

    return (customer.trim().to_string(), goods.trim().to_string(), sacks.trim().to_string());
}

func read_goods(pos text: string) -> Goods
{
    return match text
    {
        case "oats" { yield Oats; }
        case "hay" { yield Hay; }
        case "carrots" { yield Carrots; }
        case _ { yield Other(text); }
    };
}
```

`split_line` returns three texts at once. Values in parentheses are a **tuple**, which is a struct for people in a hurry. The parts have no names, only an order. `let (customer, rest) = ...` takes one apart again and gives you a name for each part.

`split_first` cuts a text at the first comma and gives you what's before and after it. If there's no comma, you get nothing, and the `?` at the end takes care of that. `trim` removes the spaces around a text. It gives you a view into the line and not a text of its own, and `to_string` makes one out of it. Again, more about that in part 9.

Now we can put it all together:

```bray
func read_line(pos line: string) -> Result<Delivery, LineError>
{
    if let ?(customer, goods, sacks) = split_line(line)
    {
        return Ok(
            {
                customer = customer,
                goods = read_goods(goods),
                sacks = try read_sacks(sacks),
            }
        );
    }

    return Error(Incomplete);
}
```

There's one new word in there, and it's `try`. `read_sacks` returns a `Result`, but the field wants a number. `try` opens the `Result`. If there's an `Ok` inside, you get its value, and the program goes on. If there's an `Error`, the function stops and returns that error to its own caller. So `try` does for errors what `?` does for missing values.

It has to be written down, every time. That looks a bit noisy at first. But when you read a function, you can see each place where it may end early, and nothing else can end it behind your back.

## Report what's wrong

The functions are ready, and nobody calls them yet. Replace the whole `main` with this one, and add `report` below it:

```bray
func main()
{
    report("Ada, oats, 3");
    report("Bo, hay");
    report("Cleo, rope, 1");
    report("Ada, carrots, many");
}

func report(pos line: string)
{
    match read_line(line)
    {
        case Ok(delivery) { print_bill(delivery); }
        case Error(Incomplete) { std.io.print_line(f"Something is missing in '{line}'"); }
        case Error(NotANumber(text)) { std.io.print_line(f"'{text}' isn't a number"); }
    }
}
```

Patterns can stand inside other patterns. `Error(NotANumber(text))` fits a result that's an error, and an error that's about a number, and it takes out the text. Run `bray run`:

```text
Ada pays 9
Something is missing in 'Bo, hay'
We have to ask about the price for Cleo
'many' isn't a number
```

Two of these lines are broken, and the program dealt with all four. If you add another variant to `LineError`, the compiler will lead you to this `match`, and you'll decide how to report it.

What if you don't care about the error? Call `read_line("Bo, hay");` on a line of its own, and the compiler warns you that you've ignored a result. To throw it away on purpose, write `_ = read_line("Bo, hay");`. Then everybody can see that it was you.

## Know when to panic

In part 2, we saw a **panic** when a number didn't fit into its type. The program stopped with a message. So when do you return an error, and when does a program panic?

An error is something that can happen in a program without mistakes. Customers mistype things, files are missing, and networks go away. The program has to have an answer.

A panic means that the program itself is wrong. It has calculated a number that can't exist, or asked for the eleventh sack on a cart with ten. There's no good answer to that, because whoever wrote the code didn't think of it. So the program stops before it can do more damage.

You can cause one yourself with `panic("The cart has five wheels")`, and with `assert(wheels == 4)`, which panics if its condition is false. Use them for things that you believe are impossible. Don't use them for things that your customers do on a regular basis.

## Check the finished program

`describe` has done its job, and you can delete it. This is the whole program:

```bray
module app;

using core.numeric;
using core.string;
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

    func price() -> i32?
    {
        return match self
        {
            case Oats { yield 3; }
            case Hay { yield 2; }
            case Carrots { yield 4; }
            case Other(_) { yield none; }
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

    func total() -> i32?
    {
        let price: i32 = self.goods.price()?;

        return price * self.sacks;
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

union LineError
{
    Incomplete;
    NotANumber(pos text: string);
}

func main()
{
    report("Ada, oats, 3");
    report("Bo, hay");
    report("Cleo, rope, 1");
    report("Ada, carrots, many");
}

func report(pos line: string)
{
    match read_line(line)
    {
        case Ok(delivery) { print_bill(delivery); }
        case Error(Incomplete) { std.io.print_line(f"Something is missing in '{line}'"); }
        case Error(NotANumber(text)) { std.io.print_line(f"'{text}' isn't a number"); }
    }
}

func print_bill(pos delivery: Delivery)
{
    match delivery.total()
    {
        case ?total { std.io.print_line(f"{delivery.customer} pays {total}"); }
        case none { std.io.print_line(f"We have to ask about the price for {delivery.customer}"); }
    }
}

func read_sacks(pos text: string) -> Result<i32, LineError>
{
    if let Ok(sacks) = i32.parse(&text)
    {
        return Ok(sacks);
    }

    return Error(NotANumber(text));
}

func split_line(pos line: string) -> (string, string, string)?
{
    let (customer, rest) = line.split_first(",")?;
    let (goods, sacks) = rest.split_first(",")?;

    return (customer.trim().to_string(), goods.trim().to_string(), sacks.trim().to_string());
}

func read_goods(pos text: string) -> Goods
{
    return match text
    {
        case "oats" { yield Oats; }
        case "hay" { yield Hay; }
        case "carrots" { yield Carrots; }
        case _ { yield Other(text); }
    };
}

func read_line(pos line: string) -> Result<Delivery, LineError>
{
    if let ?(customer, goods, sacks) = split_line(line)
    {
        return Ok(
            {
                customer = customer,
                goods = read_goods(goods),
                sacks = try read_sacks(sacks),
            }
        );
    }

    return Error(Incomplete);
}
```

And this is what it prints:

```text
Ada pays 9
Something is missing in 'Bo, hay'
We have to ask about the price for Cleo
'many' isn't a number
```

## Exercises

1. `Ada, oats, -3` is a perfectly valid order, as far as our program knows. Add a variant to `LineError`, and reject everything below one sack. What does the compiler ask you to do next?
2. Change `sack_weight` so that it returns `none` for the rope. Which other parts of the program have to change?
3. Write a function that returns the customer of a line, or `none` if the line has no comma. Do you need an `if`?

<details>
<summary>Solutions</summary>

**Exercise 1.** Add `NoSacks;` to `LineError`, and check the number in `read_sacks`:

```bray
func read_sacks(pos text: string) -> Result<i32, LineError>
{
    if let Ok(sacks) = i32.parse(&text)
    {
        if sacks < 1
        {
            return Error(NoSacks);
        }

        return Ok(sacks);
    }

    return Error(NotANumber(text));
}
```

After that, the `match` in `report` is incomplete, and the compiler wants to know what to tell the customer:

```bray
case Error(NoSacks) { std.io.print_line("An order needs at least one sack"); }
```

**Exercise 2.** The return type becomes `i32?`, and the case for `Other` yields `none`. Then `weight` in `Delivery` can't multiply anymore, so it needs a `?` and a new return type as well:

```bray
func weight() -> i32?
{
    return self.sacks * self.goods.sack_weight()?;
}
```

Everybody who calls `weight` has to deal with that in turn. In our program, nobody does anymore, so you're done. The compiler led you from one place to the next, and when it's silent, you've found all of them.

**Exercise 3.** You don't. The `?` does it:

```bray
func customer_of(pos line: string) -> string?
{
    let (customer, _) = line.split_first(",")?;

    return customer.trim().to_string();
}
```

</details>

## Next up

Your program can now say that it doesn't know something, and it can say what's wrong and carry on.

Until now, we've handed values around without asking who they belong to. For numbers and text, that's fine. For a sack of oats, it isn't, because there's only one of it. [Part 8: Find out who owns a value](08-ownership.md) is about the idea that makes Bray different from most languages that you may know. Take your time with it, and maybe an apple.
