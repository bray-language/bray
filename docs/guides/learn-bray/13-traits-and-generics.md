# Learn Bray, part 13: Say what types have in common

A sack of oats has a weight. So does a customer who wants a ride home on the cart. They have nothing else in common, and the donkey doesn't care. It wants to know how heavy they are.

In this part, we'll write down what different types have in common, and then we'll write a function that works for all of them, even for types that nobody has thought of yet. You've been using such functions and types for a while, so you'll also find out what the angle brackets were about.

We'll continue with the program from [part 12](12-tests.md).

## Ask for what everybody has

In one of our tests, we compare the name of the goods with `"oats"`. What we mean is that the goods are oats. Change the line in `tests/log.bray`:

```bray
std.testing.assert_equal(&delivery.goods, &log.Goods.Oats);
```

Run `bray test`:

```text
error E7319: log.Goods doesn't implement Equatable<log.Goods>, which is needed here

at tests/log.bray:23:5..23:62
   |
23 |     std.testing.assert_equal(&delivery.goods, &log.Goods.Oats);
   |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ selection fails here
   > help: Name the trait in `@parts(...)` above the declaration of your type when all of its parts have the trait. Otherwise write an implementation of it.
```

`assert_equal` has to compare two values, and nobody has said that goods can be compared. `Equatable` is the name of that ability. Bray calls it a **trait**. A trait is something that a type can do, and other code can ask for it.

For numbers and texts, the library has already done that. For our own types, we have to decide it. Most of the time, the answer is obvious. Two values are equal if all their parts are equal. In that case, you don't have to write any code, and the help tells you how to say it. Change the beginning of `Goods` in `src/log.bray`:

```bray
@parts(Equatable, core.format.Format)
union Goods
```

And add `using core.format;` above `using core.numeric;`. Run `bray test`, and all tests pass.

You've seen `@parts(Copyable)` in part 8. This is the same idea. The type gets an ability by using the one of its parts. The second trait in the list, `core.format.Format`, is the ability to be turned into text. `assert_equal` needs it, because it wants to show you both values when they're different. A text with the capital letters would now be reported as `expected Oats, but found Other("Oats")`.

So why did we write the method `name()` in part 6, if one line is enough? `@parts` writes the names as they are in the code. That's what you want in a test or when you hunt for a mistake. Your customers would rather read `oats`.

## Write a trait

Now let's get back to the customers on the cart. Create `src/weight.bray`:

```bray
module weight;

using std.collection;

trait Weighable
{
    func weight() -> i32;
}

struct Passenger
{
    name: string;
    kilograms: i32;
}
```

A trait looks like a struct with methods, but the method has no body. `Weighable` doesn't say how to weigh something. It says that there's a way.

Next, we say how it works for a passenger. Add this to the end of the file:

```bray
impl Passenger(Weighable)
{
    func weight() -> i32
    {
        return self.kilograms;
    }
}
```

`impl` is short for implementation. If you leave out the method, or if it returns something else than an `i32`, the compiler complains. Whoever claims to be weighable has to be weighed.

A delivery already has a method with the right name. But having a method called `weight` doesn't make it weighable. In Go and TypeScript, it would. In Bray, nothing important happens by accident. Somebody might have a method `weight` that returns pounds, or the importance of an argument.

In `src/log.bray`, move the method out of the struct and into an implementation below it:

```bray
impl Delivery(weight.Weighable)
{
    func weight() -> i32
    {
        return self.sacks * self.goods.sack_weight();
    }
}
```

The trait comes from another module, so add `using weight;` below `using std.collection;`.

If you know interfaces from Java or C#, a trait does the same job. The difference is where you say it. An interface is part of the type, so only its author can add one. An `impl` stands on its own, and you can write one for your own trait and a type that somebody else has made.

## Write a function for many types

Now we can write a function that adds up the weights of things, whatever they are. Add it to the end of `src/weight.bray`:

```bray
func total_weight<T>(pos things: &std.collection.List<T>) -> i32
{
    let mut total: i32 = 0;

    for thing in things.*
    {
        total += thing.weight();
    }

    return total;
}
```

The `<T>` after the name makes it a **generic** function. `T` stands for a type that we don't know yet. Whoever calls the function decides what it is. With a list of deliveries, `T` is `log.Delivery`. With a list of passengers, it's `Passenger`.

Run `bray check`:

```text
error E6001: could not resolve 'weight'

at src/weight.bray:30:18..30:29
   |
30 |         total += thing.weight();
   |                  ^^^^^^^^^^^^ selection fails here
   > note: 'thing' has the type &T
   > note: T stands for many types, so a value of it only has the members that a `with(...)` clause promises. This trait has the member: 'weight.Weighable'
```

`T` could be anything. It could be a number, or a text, and those have no weight. The function has to say what it needs, and the last note already knows what that is:

```bray
func total_weight<T>(pos things: &std.collection.List<T>) -> i32
    with(T: Weighable)
{
    let mut total: i32 = 0;

    for thing in things.*
    {
        total += thing.weight();
    }

    return total;
}
```

`with(T: Weighable)` means that `T` can be any type, as long as it's weighable. That's a promise from the caller, and the function can use everything that the trait offers. It can't use anything else, not even if all the types that we have in mind happen to have it.

It's a bit like a contract. `requires` is about values, and `with` is about types.

Use the function in `print_report`. We don't have to add up the weights in the loop anymore:

```bray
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

    for (customer, sacks) in log.count_sacks(&report.deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }

    let kilograms: i32 = weight.total_weight(&report.deliveries);

    std.io.print_line(f"The donkey carries {scale.units.pounds(kilograms): precision = 0} pounds");
}
```

Add `using weight;` below `using std.process;` in `src/main.bray`, and run `bray run -- orders.txt`. The output is the same as before.

What happens if you pass it something that can't be weighed? Take a list of texts, such as `report.problems`, and run `bray check`:

```text
error E7319: string doesn't implement weight.Weighable, which is needed here

at src/main.bray:49:26..49:62
   |
49 |     let kilograms: i32 = weight.total_weight(&report.problems);
   |                          ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ selection fails here
   > help: Implement the trait for this type. An implementation with a `with(...)` clause only counts where its conditions hold.
```

Problems can weigh on you, but not on the donkey. Change it back.

You might wonder what it costs to write a function for types that aren't known. Nothing, while the program runs. When the program is compiled, Bray makes a separate version of the function for each type that you use it with. Each of them is as fast as if you had written it by hand.

## Recognize what you've been using

`std.collection.List<i32>` is a generic type. Somebody wrote a list once, for any `T`, and it has been holding our numbers, deliveries, and texts ever since. `Result<i32, LineError>` has two such types. And an `i32?` is one as well, only with a nicer name.

You can write your own in the same way. Here's a struct for two things of the same type:

```bray
struct Pair<T>
{
    left: T;
    right: T;
}
```

Most of the time, you don't have to. Generic code is harder to read than code for a single type. Write it for the type that you have, and make it generic when the second one shows up. If it never does, you've saved yourself some work.

These are the traits that you'll meet most often:

| Trait | Values of the type can |
| --- | --- |
| `Equatable` | be compared with `==` and `!=` |
| `Comparable` | also be compared with `<` and `>` |
| `TotalOrder` | also be sorted, and be the key of an `OrderedMap` |
| `Copyable` | be copied by an assignment |
| `core.format.Format` | be printed, and be used in a text with `f` |
| `std.clone.Cloneable` | be copied with `clone()` |
| `Iterable` | be used in a `for` loop |

You can put the first six into `@parts(...)` if all the parts of your type have the trait. `TotalOrder` includes `Comparable`, so you only name one of those two. The same goes for `Copyable` and `Cloneable`, because what can be copied doesn't need `clone()`. The error message for a missing trait names it, so you don't have to learn the list by heart.

## Mix different types

A `List<T>` holds values of a single type. What if the cart carries a delivery and a passenger? Then we don't want a list of one certain type. We want a list of things that can be weighed. Add this to the end of `src/weight.bray`:

```bray
func print_weights(pos things: &std.collection.List<&view Weighable>)
{
    for thing in things.*
    {
        std.io.print_line(f"{thing.weight()} kg");
    }
}
```

`&view Weighable` is a borrowed value of which we know only that it's weighable. We can ask for its weight, and we can't ask for anything else, because we don't know what it is. The function prints something, so add `using std.io;` below `using std.collection;`.

Let's try it at the beginning of `main`, where it's easy to delete again:

```bray
let bo: weight.Passenger =
{
    name = "Bo",
    kilograms = 80,
};

let hay: log.Delivery =
{
    customer = "Ada",
    goods = log.Goods.Hay,
    sacks = 2,
};

let mut on_board: std.collection.List<&view weight.Weighable> = std.collection.List<&view weight.Weighable>();

on_board.push(&bo);
on_board.push(&hay);

weight.print_weights(&on_board);
```

Run `bray run`:

```text
80 kg
30 kg
Which file should I read?
```

Here, the program finds out while it's running which `weight` it has to call. It costs a tiny bit of time for each call, and the list only borrows its values. Use a view when you need to mix types, and a generic function when you don't.

Delete the lines from `main`, and delete `print_weights` along with the line `using std.io;` in `src/weight.bray`. Bo can walk.

## Check the finished program

This is `src/weight.bray`:

```bray
module weight;

using std.collection;

trait Weighable
{
    func weight() -> i32;
}

struct Passenger
{
    name: string;
    kilograms: i32;
}

impl Passenger(Weighable)
{
    func weight() -> i32
    {
        return self.kilograms;
    }
}

func total_weight<T>(pos things: &std.collection.List<T>) -> i32
    with(T: Weighable)
{
    let mut total: i32 = 0;

    for thing in things.*
    {
        total += thing.weight();
    }

    return total;
}
```

And this is `src/log.bray`:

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

`bray test` and `bray run -- orders.txt` print the same as in part 12. We've changed how the program works, and nobody can see it. The tests have told us that we didn't break anything.

## Exercises

1. Write a generic function `heaviest` that returns the heaviest thing in a list, or `none` if the list is empty.
2. Write a test that checks a whole delivery with one `assert_equal`. What do you have to change?
3. Write a trait `Describable` with a method `describe` that returns a text. Implement it for `Delivery` and `Passenger`.

<details>
<summary>Solutions</summary>

**Exercise 1.** It's the same loop as the one for the largest delivery in part 10, but now it works for passengers, too:

```bray
func heaviest<T>(pos things: &std.collection.List<T>) -> (&T)?
    with(T: Weighable)
{
    let mut best: (&T)? = none;

    for thing in things.*
    {
        if let ?current = best
        {
            if thing.weight() <= current.weight()
            {
                continue;
            }
        }

        best = thing;
    }

    return best;
}
```

**Exercise 2.** `Delivery` needs the same two traits as `Goods`. All its parts have them by now, so `@parts` can do it:

```bray
@parts(Equatable, core.format.Format)
struct Delivery
```

```bray
let expected: log.Delivery =
{
    customer = "Ada",
    goods = log.Goods.Oats,
    sacks = 3,
};

std.testing.assert_equal(&delivery, &expected);
```

If a test like this fails, it shows you all the fields of both deliveries.

**Exercise 3.** The trait has one method, and each type has its own way to do it:

```bray
trait Describable
{
    func describe() -> string;
}

impl Passenger(Describable)
{
    func describe() -> string
    {
        return f"{self.name} wants a ride".to_string();
    }
}
```

The one for `Delivery` belongs in `src/log.bray`:

```bray
impl Delivery(weight.Describable)
{
    func describe() -> string
    {
        return f"{self.sacks} sacks of {self.goods.name()} for {self.customer}".to_string();
    }
}
```

</details>

## Next up

You can now write code for types that don't exist yet, and you know what all those angle brackets mean.

[Part 14: Clean up, and do several things at once](14-cleanup-and-tasks.md) writes the first file of our own. Then we'll hire a second donkey.
