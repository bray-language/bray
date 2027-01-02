# Learn Bray, part 10: Keep many values in lists and maps

In [part 7](07-missing-values-and-errors.md), our program read four orders, and we had to write four lines of code for it. Now we know who owns a value and how to lend one, so we can finally keep all of them in one place.

In this part, we'll put the orders into a list, go through it in three different ways, and find out how many sacks each customer gets. In the middle of it, we'll try to saw off the branch that we're sitting on.

We'll continue with the `deliveries` project from part 7. The functions and types stay where they are. First, we'll try out lists on a few numbers. Add a line below `using core.string;`:

```bray
using std.collection;
```

Then delete the function `report`, and replace `main` with:

```bray
func main()
{
    let mut orders: std.collection.List<i32> = std.collection.List<i32>();

    orders.push(7);
    orders.push(3);
    orders.push(12);

    std.io.print_line(f"The first of {orders.length()} orders has {orders[0]} sacks");
}
```

Run `bray run`:

```text
The first of 3 orders has 7 sacks
```

`std.collection.List<i32>` is a list of `i32` numbers. The type between the angle brackets says what the list holds, and it holds nothing else. If you try to push a text into this one, the compiler won't have it. `std.collection.List<i32>()` creates an empty list, and `push` adds a value to the end. It changes the list, so the list has to be `let mut`.

You get to a value by its position. The first one is at 0. If you've asked yourself why programmers count like that, the position says how many values come before it. Some of us have stopped asking.

## Ask for a value that isn't there

There are three orders. Let's print the one at position 3. Add this to the end of `main`:

```bray
std.io.print_line(orders[3]);
```

It compiles. Run `bray run`:

```text
panic at src/main.bray:104:23: index out of range: the index is not less than the length
```

The positions are 0, 1, and 2, so there's nothing at 3, and the program stops with a panic. In C, you'd get whatever happens to be behind the list in memory. In JavaScript, you'd get `undefined`, and the trouble would start somewhere else.

With `[3]`, you claim that there is such an order. When you aren't sure, ask with `get`. Replace the line with:

```bray
match orders.get(3)
{
    case ?sacks { std.io.print_line(sacks); }
    case none { std.io.print_line("There's no fourth order"); }
}
```

Run `bray run`. The new line is:

```text
There's no fourth order
```

## Go through a list

You met `for` with ranges in part 4. It works with lists, too, and that's what you'll use it for most of the time. Replace the `match` with:

```bray
let mut total: i32 = 0;

for sacks in orders
{
    total += sacks;
}

std.io.print_line(f"That's {total} sacks");
```

Run `bray check`:

```text
error E7001: expected i32, but found &i32

at src/main.bray:108:18..108:22
    |
108 |         total += sacks;
    |                  ^^^^^ this expression has the incompatible type
    > help: Write `sacks.*` to use the value behind the borrow.
```

This should look familiar. The loop doesn't take the numbers out of the list. It lends them to you one by one, and that's why `sacks` is a `&i32`. Write it with `.*`, as the help says:

```bray
total += sacks.*;
```

Run `bray run`. The new line is:

```text
That's 22 sacks
```

### Saw off the branch

Now for the part with the branch. A customer with more than ten sacks needs a second trip, so let's add another order to the list while we go through it. Add this loop to the end of `main`:

```bray
for sacks in orders
{
    if sacks.* > 10
    {
        orders.push(1);
    }
}
```

Run `bray check`:

```text
error E7036: 'orders' can't be mutably borrowed while a borrow of it is in use

at src/main.bray:117:13..117:18
    |
117 |             orders.push(1);
    |             ^^^^^^ used here while the borrow is still needed
    > help: Make this access after the last use of the borrow, or work on a copy of the value.
```

It's the rule from part 9. The loop borrows the list until it's done, and while somebody looks at it, nobody may change it.

It isn't just a formality. When a list runs out of space, it moves to a larger place in memory. The loop would still be looking at the old one. In C++, this is a famous way to crash a program, or worse, to not crash it. Java throws an exception while the program runs. Python and JavaScript let you do it, and then the loop skips values, or it never ends.

Write down what you want to add in a second list, and add it after the loop. Or count, as we do here. Replace the loop with:

```bray
let mut extra_trips: i32 = 0;

for sacks in orders
{
    if sacks.* > 10
    {
        extra_trips += 1;
    }
}

std.io.print_line(f"Extra trips: {extra_trips}");
```

Run `bray run`. The new line is:

```text
Extra trips: 1
```

### Change the values, or take them

A loop that only looks is the default. There are two more, and they match the two other ways to use a value. With `in mut`, you can change each value in its place, and with `in move`, you get the values themselves. Add this to the end of `main`:

```bray
for sacks in mut orders
{
    sacks.* += 1;
}

for sacks in move orders
{
    std.io.print_line(f"One more for everybody: {sacks}");
}
```

Run `bray run`. The new lines are:

```text
One more for everybody: 8
One more for everybody: 4
One more for everybody: 13
```

In the last loop, `sacks` is a plain `i32`, so there's no `.*`. The list has given everything away, and you can't use it after that. For numbers, you'd hardly ever need it. For values that can't be copied, such as our deliveries, it's the way to get them out of a list for good.

## Read the whole log

That's enough practice. Let's read some orders. Until we can read files, we'll put the log into the code. Add a constant above `main`:

```bray
const LOG: string = """
    Ada, oats, 3
    Bo, hay, 12
    Cleo, rope, 1
    Ada, carrots, many
    Bo, hay
    Ada, carrots, 4
    """;
```

A text between three quotes can have several lines. The spaces in front of the closing quotes decide where a line starts. Everything in front of that position belongs to your code, and isn't part of the text.

Then replace `main`, and add `read_log` below it:

```bray
func main()
{
    let deliveries: std.collection.List<Delivery> = read_log(LOG);

    for delivery in deliveries
    {
        print_bill(delivery);
    }
}

func read_log(pos input: string) -> std.collection.List<Delivery>
{
    let mut deliveries: std.collection.List<Delivery> = std.collection.List<Delivery>();
    let mut number: i32 = 0;

    for line in input.lines()
    {
        number += 1;

        match consume read_line(line.to_string())
        {
            case Ok(delivery) { deliveries.push(delivery); }
            case Error(Incomplete) { std.io.print_line(f"Line {number}: something is missing"); }
            case Error(NotANumber(text)) { std.io.print_line(f"Line {number}: '{text}' isn't a number"); }
        }
    }

    return deliveries;
}
```

`input.lines()` gives you one line after the other, each of them as a view into the text. The list isn't part of `read_log` for long. The function creates it, fills it, and hands it over to `main`.

`match consume` is new. A plain `match` only looks at a value, like a plain loop. With `consume`, it takes the value apart and gives you the pieces. We need that here, because the delivery has to move into the list.

One more thing has to change. `print_bill` takes a `Delivery`, but our loop only lends us one. It only looks at it anyway, so it should have asked for a borrowed one all along. In part 7, we just didn't know how. Change its first line:

```bray
func print_bill(pos delivery: &Delivery)
```

Run `bray run`:

```text
Line 4: 'many' isn't a number
Line 5: something is missing
Ada pays 9
Bo pays 24
We have to ask about the price for Cleo
Ada pays 16
```

The program reports the two bad lines with their numbers, and it uses the four others.

## Add things up in a map

Ada appears twice, and we'd like to know how many sacks she gets in total. We need something in which we can look up a number by a name. That's called a **map**. In Python, it's a dictionary, and in JavaScript, it's a `Map` or an object.

Add this function to the end of the file:

```bray
func count_sacks(pos deliveries: &std.collection.List<Delivery>) -> std.collection.OrderedMap<string, i32>
{
    let mut totals: std.collection.OrderedMap<string, i32> = std.collection.OrderedMap<string, i32>();

    for delivery in deliveries.*
    {
        totals.get_or_insert(delivery.customer, 0).* += delivery.sacks;
    }

    return totals;
}
```

An `OrderedMap<string, i32>` has a `string` as its **key** and an `i32` as its value. `get_or_insert` looks for the customer. If there's no entry yet, it creates one with a 0. Then it lends you the number, and you can change it with `.*`.

The function only borrows the list, so the loop needs a `.*` as well. `deliveries` is a borrow here, and `deliveries.*` is the list behind it.

Add this to the end of `main`:

```bray
for (customer, sacks) in count_sacks(&deliveries)
{
    std.io.print_line(f"{customer}: {sacks}");
}
```

Run `bray run`. The new lines are:

```text
Ada: 7
Bo: 12
Cleo: 1
```

A loop over a map gives you the key and the value of each entry. `OrderedMap` keeps its entries sorted by their keys, so Ada always comes first. There's also a `HashMap`, which doesn't keep any useful order but is faster when it gets large. To look up a single customer, use `get(&"Ada")`. As with the list, the answer can be `none`.

## Choose the right one

You now know the two collections that you'll use for almost everything. If you have many of something, use a `List`. If you look things up by a name or a number, use a map.

There's one more that you may see, and it's the array. `[3, 12, 7]` is an array with three numbers, and its type is `[i32; 3]`. The length is part of the type, so it can never grow or shrink. That makes it a good choice for the days of the week, and a bad one for customers.

```bray
let carts: [i32; 3] = [3, 12, 7];
```

## Check the finished program

This is the whole program:

```bray
module app;

using core.numeric;
using core.string;
using std.collection;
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

const LOG: string = """
    Ada, oats, 3
    Bo, hay, 12
    Cleo, rope, 1
    Ada, carrots, many
    Bo, hay
    Ada, carrots, 4
    """;

func main()
{
    let deliveries: std.collection.List<Delivery> = read_log(LOG);

    for delivery in deliveries
    {
        print_bill(delivery);
    }

    for (customer, sacks) in count_sacks(&deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }
}

func read_log(pos input: string) -> std.collection.List<Delivery>
{
    let mut deliveries: std.collection.List<Delivery> = std.collection.List<Delivery>();
    let mut number: i32 = 0;

    for line in input.lines()
    {
        number += 1;

        match consume read_line(line.to_string())
        {
            case Ok(delivery) { deliveries.push(delivery); }
            case Error(Incomplete) { std.io.print_line(f"Line {number}: something is missing"); }
            case Error(NotANumber(text)) { std.io.print_line(f"Line {number}: '{text}' isn't a number"); }
        }
    }

    return deliveries;
}

func print_bill(pos delivery: &Delivery)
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

func count_sacks(pos deliveries: &std.collection.List<Delivery>) -> std.collection.OrderedMap<string, i32>
{
    let mut totals: std.collection.OrderedMap<string, i32> = std.collection.OrderedMap<string, i32>();

    for delivery in deliveries.*
    {
        totals.get_or_insert(delivery.customer, 0).* += delivery.sacks;
    }

    return totals;
}
```

And this is what it prints:

```text
Line 4: 'many' isn't a number
Line 5: something is missing
Ada pays 9
Bo pays 24
We have to ask about the price for Cleo
Ada pays 16
Ada: 7
Bo: 12
Cleo: 1
```

## Exercises

1. Write a function that finds the delivery with the most sacks. What should it return if the list is empty? Does it have to copy the delivery?
2. Print the customers who get more than ten sacks in total, each on a line of their own.
3. In the first experiment, call `orders.sort_stable();` before the loop that adds up the sacks. Can you call it inside of the loop?

<details>
<summary>Solutions</summary>

**Exercise 1.** An empty list has no largest delivery, so the result is optional. It borrows the delivery from the list and copies nothing:

```bray
func largest(pos deliveries: &std.collection.List<Delivery>) -> (&Delivery)?
{
    let mut best: (&Delivery)? = none;

    for delivery in deliveries.*
    {
        if let ?current = best
        {
            if delivery.sacks <= current.sacks
            {
                continue;
            }
        }

        best = delivery;
    }

    return best;
}
```

**Exercise 2.** Check the number in the loop over the map:

```bray
for (customer, sacks) in count_sacks(&deliveries)
{
    if sacks > 10
    {
        std.io.print_line(customer);
    }
}
```

There's no `.*` here, and that's not a mistake. Nobody else has a name for this map, so the loop doesn't have to borrow it. It takes the map and gives you the values. If you store the map in a variable first, you need the `.*` again.

**Exercise 3.** Before the loop, it sorts the numbers from small to large. Inside of it, you get the same error as with `push`. Sorting changes the list, and you don't shuffle the cards while somebody is reading them.

</details>

## Next up

The program reads a whole log, and it knows who gets what. It has also grown to almost two hundred lines in a single file.

[Part 11: Split the program and read a file](11-files-modules-and-packages.md) tidies up. And the log finally moves out of the code.
