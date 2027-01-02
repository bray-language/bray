# Learn Bray, part 15: Make promises that the compiler checks

In part 7, we left a gap in our program. Somebody can order -3 sacks, and the program sends a bill for -9. You may have closed it in an exercise. The program in this guide still has it, and no test has found it, because nobody has written a test for it.

In this last part, we'll plan how many trips the donkey has to make. The compiler will look at our plan, and it'll notice the gap without being asked. We'll also see what to do when it can't know something, and what it means if you ask it to trust you.

We'll continue with `deliveries` from [part 14](14-cleanup-and-tasks.md).

## Plan the carts

The cart has been waiting in `src/carts.bray` since part 11. It holds ten sacks and knows how many are on it. To fill it up, we have to know how much room is left. Add this method above `load`:

```bray
func room() -> i32
    ensures(result == CART_SIZE - self.loaded)
{
    return CART_SIZE - self.loaded;
}
```

If you did the exercises in part 5, you've seen it before. The `ensures` tells everybody what the result means, and not just that it's a number.

Let's also be strict about `load`. It should only add sacks, and there should never be fewer than none on the cart. Change the beginning of `Cart`, and the `requires` of `load`:

```bray
struct Cart
    requires(self.loaded >= 0, self.loaded <= CART_SIZE)
```

```bray
mut func load(pos sacks: i32)
    requires(sacks >= 0, sacks <= CART_SIZE - self.loaded)
    ensures(self.loaded == old.self.loaded + sacks)
```

Now for the plan. We take one delivery after the other. If it doesn't fit, we fill the cart to the top, send it off, and continue with an empty one. Add two lines below `module carts;`:

```bray
using log;
using std.collection;
```

And this to the end of the file:

```bray
func count_trips(pos deliveries: &std.collection.List<log.Delivery>) -> i32
{
    let mut trips: i32 = 0;
    let mut cart: Cart = {};

    for delivery in deliveries.*
    {
        let mut waiting: i32 = delivery.sacks;

        while waiting > cart.room()
        {
            waiting -= cart.room();
            trips += 1;
            cart = {};
        }

        cart.load(waiting);
    }

    if cart.loaded > 0
    {
        trips += 1;
    }

    return trips;
}
```

Run `bray check`:

```text
error E7149: cannot establish call requirement `(waiting >= 0)`

at src/carts.bray:43:9..43:26
   |
43 |         cart.load(waiting);
   |         ^^^^^^^^^^^^^^^^^^ the required condition is not established here
   > help: establish the condition first, for example with a branch or an assertion, or require it in the enclosing declaration
```

Look at what it doesn't complain about. After the loop, `waiting` is at most as large as the room on the cart, and it knows that. What it can't prove is that `waiting` isn't negative.

And it's right. If `delivery.sacks` is -3, then -3 sacks are waiting, and they'd fit on any cart.

## Fix it where it belongs

The error is in `count_trips`, and it's tempting to fix it there. We could write `if waiting > 0` around the last line, and the compiler would be happy. Ada would still get a bill for -9.

The real mistake is somewhere else. There shouldn't be a delivery with -3 sacks in the first place. So let's say that. In `src/log.bray`, change the beginning of `Delivery`:

```bray
struct Delivery
    requires(self.sacks >= 1)
```

Run `bray check`. The error in `count_trips` is gone. If every delivery has at least one sack, the plan works. But there are two new ones, and now they're where the trouble starts. The first one is:

```text
error E7149: cannot establish type requirement `(self.sacks >= 1)`

at src/log.bray:67:9..67:26
   |
67 |         self.sacks += more;
   |         ^^^^^^^^^^^^^^^^^^ nothing proves the requirement of the type after this
   > help: establish the condition first, for example with a branch or an assertion, or require it in the enclosing declaration
```

Our method `add` takes any number, so somebody could add -20 sacks. That's easy to fix. Change its first lines:

```bray
mut func add(pos more: i32)
    requires(more >= 0)
```

The second error points at `read_line`, where a delivery is created from whatever the customer has typed. That's where the gap has been since part 7. We have to check the number there. Add a variant to `LineError`, below `Incomplete`:

```bray
NoSacks;
```

Replace `read_line`:

```bray
func read_line(pos line: string) -> Result<Delivery, LineError>
{
    if let ?(customer, goods, sacks) = split_line(line)
    {
        let count: i32 = try read_sacks(sacks);

        if count < 1
        {
            return Error(NoSacks);
        }

        return Ok(
            {
                customer = customer,
                goods = read_goods(goods),
                sacks = count,
            }
        );
    }

    return Error(Incomplete);
}
```

And tell `explain` about it:

```bray
case NoSacks { yield "an order needs at least one sack"; }
```

Run `bray check`. Everything is fine, and this time, "fine" means something. Nobody can create a delivery without a sack, no matter how many functions we add. Everybody who gets one can rely on it, and doesn't have to check it again.

This is how contracts work best. Write a condition where you need it. Then follow the errors until you've reached the place where the number comes into your program. That's where the check belongs, and you need it only once.

Use the plan at the end of `print_report` in `src/main.bray`:

```bray
std.io.print_line(f"That takes {carts.count_trips(&report.deliveries)} trips");
```

Add `using carts;` above `using files;`, and add a line to `orders.txt`:

```text
Dora, oats, -3
```

Run `bray run -- orders.txt`:

```text
Line 4: 'many' isn't a number
Line 5: something is missing
Line 7: an order needs at least one sack
Ada pays 9
Bo pays 24
We have to ask about the price for Cleo
Ada pays 16
The sacks for each customer are in report.txt
The donkey carries 761 pounds
That takes 2 trips
```

## Give a condition a name

`sacks <= CART_SIZE - self.loaded` is easy to check and not so easy to read. You can give it a name with a **predicate**. Add this above `Cart`:

```bray
predicate fits(sacks: i32, room: i32) = sacks <= room;
```

And use it in `load`:

```bray
requires(sacks >= 0, fits(sacks = sacks, room = CART_SIZE - self.loaded))
```

Run `bray check`. Nothing has changed for the compiler. It looks through the name. But whoever reads `load` now sees that the sacks have to fit, and can look up what that means.

## Check while the program runs

Sometimes, you know something that the compiler can't work out. Or the proof would take more effort than the whole thing is worth. Then you can ask Bray to check the condition while the program runs, and to panic if it's false.

You already know how to do that inside a function. After `assert(sacks <= 5);`, the compiler takes the condition for granted, because the program wouldn't get any further if it were false. You can use `assert` in a contract, too:

```bray
func carry_home(pos sacks: i32)
    requires(assert(sacks <= 5, "The donkey carries at most five sacks"))
{
    std.io.print_line(f"Carrying {sacks} sacks home");
}
```

Everybody can call this function without proving anything. If Bray can't prove the condition at the call, it checks it right before the function starts. If it can, it leaves the check out.

So you have a choice for each condition. Without `assert`, a mistake can't be compiled. With `assert`, it can't be overlooked. What you can't have is a contract that nobody checks. In most languages, that's called a comment.

## Know what trust means

There are things that no compiler can prove. If you read from a certain address in memory, Bray can't know whether there's anything useful. If you call a function that somebody has written in C, it can't know what that function does.

Bray lets you do both. But such a function has to be marked with `trusted`, and so does the module that it's in. Whoever uses it has to accept it in their `bray-workspace.json`. `trusted` doesn't switch off the rules. It says that a person has checked what the compiler couldn't, and it leaves a name at the scene.

You haven't needed it in this whole guide, and that's normal. The library uses it in many places so that you don't have to. When you do need it one day, keep it small, and write down why you believe that it's correct. The chapter on [contracts and trust](../../language/contracts-and-trust.md) in the language specification explains all of it.

## Check the finished program

This is `src/carts.bray`:

```bray
module carts;

using log;
using std.collection;

const CART_SIZE: i32 = 10;

predicate fits(sacks: i32, room: i32) = sacks <= room;

struct Cart
    requires(self.loaded >= 0, self.loaded <= CART_SIZE)
{
    mut loaded: i32 = 0;

    func room() -> i32
        ensures(result == CART_SIZE - self.loaded)
    {
        return CART_SIZE - self.loaded;
    }

    mut func load(pos sacks: i32)
        requires(sacks >= 0, fits(sacks = sacks, room = CART_SIZE - self.loaded))
        ensures(self.loaded == old.self.loaded + sacks)
    {
        self.loaded += sacks;
    }
}

func count_trips(pos deliveries: &std.collection.List<log.Delivery>) -> i32
{
    let mut trips: i32 = 0;
    let mut cart: Cart = {};

    for delivery in deliveries.*
    {
        let mut waiting: i32 = delivery.sacks;

        while waiting > cart.room()
        {
            waiting -= cart.room();
            trips += 1;
            cart = {};
        }

        cart.load(waiting);
    }

    if cart.loaded > 0
    {
        trips += 1;
    }

    return trips;
}
```

This is `src/log.bray`:

```bray
module log;

using core.format;
using core.numeric;
using core.string;
using std.collection;
using weight;

@parts(Equatable, core.format.Format)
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
    requires(self.sacks >= 1)
{
    customer: string;
    goods: Goods = Goods.Oats;
    mut sacks: i32;

    func total() -> i32?
    {
        let price: i32 = self.goods.price()?;

        return price * self.sacks;
    }

    mut func add(pos more: i32)
        requires(more >= 0)
    {
        self.sacks += more;
    }
}

impl Delivery(weight.Weighable)
{
    func weight() -> i32
    {
        return self.sacks * self.goods.sack_weight();
    }
}

union LineError
{
    Incomplete;
    NoSacks;
    NotANumber(pos text: string);
}

struct Log
{
    mut deliveries: std.collection.List<Delivery> = std.collection.List<Delivery>();
    mut problems: std.collection.List<string> = std.collection.List<string>();
}

func read_log(pos input: string) -> Log
{
    let mut result: Log = {};
    let mut number: i32 = 0;

    for line in input.lines()
    {
        number += 1;

        match consume read_line(line.to_string())
        {
            case Ok(delivery) { result.deliveries.push(delivery); }
            case Error(error) { result.problems.push(f"Line {number}: {explain(error)}".to_string()); }
        }
    }

    return result;
}

func explain(pos error: LineError) -> string
{
    return match error
    {
        case Incomplete { yield "something is missing"; }
        case NoSacks { yield "an order needs at least one sack"; }
        case NotANumber(text) { yield f"'{text}' isn't a number".to_string(); }
    };
}

func count_sacks(pos deliveries: &std.collection.List<Delivery>) -> std.collection.OrderedMap<string, i32>
{
    let mut totals: std.collection.OrderedMap<string, i32> = std.collection.OrderedMap<string, i32>();

    for delivery in deliveries.*
    {
        totals.get_or_insert(delivery.customer, 0).* += delivery.sacks;
    }

    return totals;
}

func read_line(pos line: string) -> Result<Delivery, LineError>
{
    if let ?(customer, goods, sacks) = split_line(line)
    {
        let count: i32 = try read_sacks(sacks);

        if count < 1
        {
            return Error(NoSacks);
        }

        return Ok(
            {
                customer = customer,
                goods = read_goods(goods),
                sacks = count,
            }
        );
    }

    return Error(Incomplete);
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
    return match text.to_lowercase()
    {
        case "oats" { yield Oats; }
        case "hay" { yield Hay; }
        case "carrots" { yield Carrots; }
        case _ { yield Other(text); }
    };
}
```

And this is `src/main.bray`:

```bray
module app;

using carts;
using files;
using log;
using scale.units;
using std.collection;
using std.io;
using std.process;
using weight;

func main()
{
    let names = std.process.arguments();

    if names.is_empty()
    {
        std.io.print_line("Which file should I read?");
    }

    for name in names.*
    {
        match files.read_text(name)
        {
            case Ok(text) { print_report(text); }
            case Error(error) { std.io.print_line(files.explain(error)); }
        }
    }
}

func print_report(pos text: string)
{
    let report: log.Log = log.read_log(text);

    for problem in report.problems
    {
        std.io.print_line(problem);
    }

    for delivery in report.deliveries
    {
        print_bill(delivery);
    }

    let mut lines: std.collection.List<string> = std.collection.List<string>();

    for (customer, sacks) in log.count_sacks(&report.deliveries)
    {
        lines.push(f"{customer}: {sacks}".to_string());
    }

    match files.save_lines(&"report.txt", lines = &lines)
    {
        case Ok(_) { std.io.print_line("The sacks for each customer are in report.txt"); }
        case Error(error) { std.io.print_line(files.explain(error)); }
    }

    let kilograms: i32 = weight.total_weight(&report.deliveries);

    std.io.print_line(f"The donkey carries {scale.units.pounds(kilograms): precision = 0} pounds");
    std.io.print_line(f"That takes {carts.count_trips(&report.deliveries)} trips");
}

func print_bill(pos delivery: &log.Delivery)
{
    match delivery.total()
    {
        case ?total { std.io.print_line(f"{delivery.customer} pays {total}"); }
        case none { std.io.print_line(f"We have to ask about the price for {delivery.customer}"); }
    }
}
```

With the additional line in `orders.txt`, `bray run -- orders.txt` prints:

```text
Line 4: 'many' isn't a number
Line 5: something is missing
Line 7: an order needs at least one sack
Ada pays 9
Bo pays 24
We have to ask about the price for Cleo
Ada pays 16
The sacks for each customer are in report.txt
The donkey carries 761 pounds
That takes 2 trips
```

## Exercises

1. Write a test that checks that an order for -3 sacks is rejected.
2. Write a test that creates three deliveries and checks the number of trips. What would you have to do to get a mistake in `count_trips` past the compiler?
3. The cart can carry ten sacks. But a sack of hay is lighter than a sack of oats, and the donkey cares about the weight. Change `Cart` so that it holds at most 250 kg.

<details>
<summary>Solutions</summary>

**Exercise 1.** It's the one from part 12, and now it passes:

```bray
@test
func rejects_orders_without_sacks()
{
    assert(log.read_line("Ada, oats, -3") matches Error(NoSacks));
}
```

**Exercise 2.** For 3, 12, and 4 sacks, the donkey has to go twice:

```bray
@test
func plans_two_trips()
{
    let report: log.Log = log.read_log("Ada, oats, 3\nBo, hay, 12\nCleo, hay, 4");

    std.testing.assert_equal(&carts.count_trips(&report.deliveries), &2);
}
```

It needs `using carts;`. Delete one of the two lines with `trips += 1;`, and the compiler says nothing. Our contracts are about the cart. Nobody has promised anything about the number of trips. That's why you need both. Contracts are for what must always be true, and tests are for what should come out.

**Exercise 3.** Count kilograms instead of sacks. Give the constant a new value and a new name, and ask the delivery for the weight of a single sack. You'll notice that you can't split a sack, so you have to load one after the other. And what if a single sack is heavier than 250 kg? The compiler will ask you about that, too.

</details>

## Where to go from here

You've made it. Fifteen parts ago, we printed a line of text. Now you have a program that reads files, reports bad orders, writes a report, plans its trips, has tests, and uses a library. More importantly, you know why it works.

Here are a few ideas for what to do next:

- **Build something of your own.** Take a small problem that you have, and not one that a guide has made up. You'll learn more in an evening than from another fifteen chapters.
- **Look things up.** The [language specification](../../language/index.md) describes every rule in detail. It's written to be precise and not to be funny, so use it when you have a question, and not as bedtime reading. Start with its [concepts](../../language/concepts.md) if you run into a word that you don't know.
- **Write less by hand.** `bray --help` lists everything that the `bray` program can do. The [extension for VS Code](../../tools/vscode-extension.md) shows you errors while you type.
- **Compare it with Rust.** If you know Rust, or want to, [Bray for Rust developers](../bray-for-rust-developers/01-build-and-organize.md) goes further into threads, overloads, and trusted code.

Bray is young, and things will change. If something in this guide is wrong, if an error message left you puzzled, or if a part was harder than it should be, please [tell us](https://github.com/bray-language/bray/issues). You're reading this with fresh eyes, and we can't do that anymore.

The donkey is in the barn. It has walked through fifteen chapters, it carried every single sack, and it was never once overloaded. We have proof.
