# Learn Bray, part 12: Test your program

Whenever we've changed something so far, we've run the program and looked at the output. That's a test. It's also a boring one, so we'll stop doing it at some point, and that's when something breaks.

In this part, we'll write tests that check the program for us. One of them will find a mistake that's been there for five chapters. We'll also notice that one of our functions can't be tested, and that this is the fault of the function.

We'll continue with the program from [part 11](11-files-modules-and-packages.md).

## Make a place for the tests

Tests are ordinary Bray code, but they don't belong in the program that your customers get. So they live in a folder of their own, and they become a second program. Create a folder `tests` next to `src`.

Then tell Bray about it in the `bray-package.json` of the project. Replace the whole file:

```json
{
  "format": 1,
  "identity": "deliveries",
  "version": {
    "workspace": true
  },
  "features": [],
  "source_roots": [
    {
      "name": "main",
      "path": "src"
    },
    {
      "name": "tests",
      "path": "tests"
    }
  ],
  "products": [
    {
      "name": "application",
      "kind": "executable",
      "source_roots": [
        "main"
      ],
      "dependencies": [
        {
          "package": "scale",
          "product": "units"
        }
      ],
      "outputs": [
        "executable"
      ]
    },
    {
      "name": "tests",
      "kind": "test",
      "source_roots": [
        "main",
        "tests"
      ],
      "dependencies": [
        {
          "package": "scale",
          "product": "units"
        }
      ],
      "outputs": [
        "executable"
      ]
    }
  ]
}
```

There are two products in it. The `application` is our program, and it's made from `src`. The product `tests` has the kind `test`, and it's made from `src` and `tests` together, so that the tests can call our functions.

## Write the first test

Create `tests/log.bray`:

```bray
@test
module tests;

using log;
using std.testing;

@test
func reads_a_line() -> Result<unit, log.LineError>
{
    let delivery: log.Delivery = try log.read_line("Ada, oats, 3");

    std.testing.assert_equal(&delivery.customer, &"Ada");
    std.testing.assert_equal(&delivery.sacks, &3);

    return Ok(unit);
}
```

The `@test` above the module says that all of it is for tests only. The one above the function says that this is a test, and not just a function that helps one.

`assert_equal` compares two values. If they're different, it panics, and then the test has failed. It only wants to look at the values, so we lend them.

A test can return a `Result`, and that's handy here, because `read_line` can fail. With `try`, an error ends the test, and the test counts as failed. `unit` is the value for "nothing in particular", so `Ok(unit)` means that everything went well.

Run the tests:

```bash
bray test
```

```text
Running 1 test
   ✓ Passed                deliveries/tests::tests.reads_a_line 5.582 ms
   ✓ Finished              1 passed, 0 failed                   5.765 ms
```

The times will be different on your computer. To see what a failure looks like, change the `3` in the last check to `4`, and run it again:

```text
Running 1 test
   × Failed                deliveries/tests::tests.reads_a_line 5.779 ms
   × Failed                0 passed, 1 failed                   5.974 ms
```

Above the last line, Bray also tells you what went wrong, and in which line of the test: `expected 4, but found 3`.

Always do that once with a new test. A test that can't fail is worse than no test, because it makes you feel good. Change it back to `3`.

## Find a mistake

Customers don't care about our spelling rules. Somebody will write `Oats` with a capital letter. What happens then? Let's write down what should happen. Add this test:

```bray
@test
func ignores_capital_letters() -> Result<unit, log.LineError>
{
    let delivery: log.Delivery = try log.read_line("Ada, Oats, 3");

    std.testing.assert_equal(&delivery.goods.name(), &"oats");

    return Ok(unit);
}
```

Run `bray test`. The important part is:

```text
Running 2 tests
   × Failed                deliveries/tests::tests.ignores_capital_letters 5.728 ms
   ✓ Passed                deliveries/tests::tests.reads_a_line            5.594 ms
   × Failed                1 passed, 1 failed                              5.856 ms
```

The reason is `expected "oats", but found "Oats"`. `read_goods` compares the text with `"oats"`, and `"Oats"` isn't the same text. So it ended up in the last case, and became something that we've never heard of, without a price. The program has done that since part 7, and it never said a word.

Change the first line of the `match` in `read_goods`:

```bray
return match text.to_lowercase()
```

Run `bray test` again, and both tests pass. We've fixed the mistake, and we've done something that's worth even more. Nobody can bring it back without being told.

That's a good habit. When you find a mistake, write a test that fails because of it. Then fix it.

## Make a function testable

Let's test the function that reads a whole log. We'd like to check two things. It should find the good lines, and it should report the bad ones.

The first one is easy, and the second one isn't. `read_log` prints the bad lines on the screen, and a test can't look at the screen. It isn't only the test that has this problem. If we wanted to send those lines to somebody by email, we couldn't do it either.

The function does two jobs. It finds out what's wrong, and it decides what to do about it. The second one is none of its business. So let's make it return what it has found. In `src/log.bray`, replace `read_log` with this:

```bray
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
```

The module doesn't print anything anymore, so you can delete the line `using std.io;` from `src/log.bray`. Now `print_report` in `src/main.bray` has to print the problems:

```bray
func print_report(pos text: string)
{
    let report: log.Log = log.read_log(text);
    let mut kilograms: i32 = 0;

    for problem in report.problems
    {
        std.io.print_line(problem);
    }

    for delivery in report.deliveries
    {
        print_bill(delivery);

        kilograms += delivery.weight();
    }

    for (customer, sacks) in log.count_sacks(&report.deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }

    std.io.print_line(f"The donkey carries {scale.units.pounds(kilograms): precision = 0} pounds");
}
```

Run `bray run -- orders.txt` and check that the output is the same as in part 11. Yes, we're looking at the screen again. It's the last time.

Now we can write the test:

```bray
@test
func reports_bad_lines()
{
    let report: log.Log = log.read_log("Ada, oats, 3\nBo, hay\nCleo, hay, many");

    std.testing.assert_equal(&report.deliveries.length(), &1);
    std.testing.assert_equal(&report.problems.length(), &2);
    std.testing.assert_equal(&report.problems[0], &"Line 2: something is missing");
}
```

`\n` in a text starts a new line. Run `bray test`, and all three tests pass.

The code is better than before, and the test has done that before it even ran. When something is hard to test, it's often because it does too many things at once.

## Check for a certain error

So far, we've compared values. To check whether something has the right shape, use `assert` with a pattern:

```bray
@test
func explains_what_is_missing()
{
    assert(log.read_line("Bo, hay") matches Error(Incomplete));
}
```

`assert` takes any condition, and panics if it's false. But it can only tell you that something was false. `assert_equal` shows you both values, so use that one when you can. For values that can be missing, there's `assert_present`. It gives you the value, and the test fails if there is none.

If you have a lot of tests and only want to run some of them, write a part of their name:

```bash
bray test reads
```

### Write your own check

Sooner or later, several tests start to look the same. Then you can put the part that they share into a function. This one reads a single line and checks what our program complains about. Add it to the end of `tests/log.bray`, together with a test that uses it:

```bray
@track_caller
func assert_problem(pos line: string, problem: string)
{
    let report: log.Log = log.read_log(line);

    std.testing.assert_equal(&report.problems[0], &problem);
}

@test
func names_each_problem()
{
    assert_problem("Bo, hay", problem = "Line 1: something is missing");
    assert_problem("Cleo, hay, many", problem = "Line 1: 'few' isn't a number");
}
```

The second line says `many`, and we've told the test to expect `few`. Run `bray test`, and the reason is:

```text
tests/log.bray:56:5: expected "Line 1: 'few' isn't a number", but found "Line 1: 'many' isn't a number"
```

That's the line in the test, and it's the one you have to fix. By default, Bray would name the place where the program stopped, which is inside of `assert_problem`. You'd know that one of your checks is wrong, and then you could guess which one. `@track_caller` tells Bray to name whoever called the function. The checks in `std.testing` do that, too.

Change `few` to `many`, and everything passes. Our program doesn't need this test, so you can delete both functions again.

## Know what not to test

You might have noticed what we didn't test. There's no test for a delivery without a number, and none for a cart with eleven sacks. The compiler has already rejected those. In many languages, half of the tests check what happens if somebody passes a text instead of a number, or nothing at all. You won't need those here.

What's left are the questions that only you can answer. Is `Oats` the same as `oats`? Is an order without a number a mistake, or does it mean one sack? No compiler knows that. A test is a good place to write down what you've decided.

## Check the finished program

This is `tests/log.bray`:

```bray
@test
module tests;

using log;
using std.testing;

@test
func reads_a_line() -> Result<unit, log.LineError>
{
    let delivery: log.Delivery = try log.read_line("Ada, oats, 3");

    std.testing.assert_equal(&delivery.customer, &"Ada");
    std.testing.assert_equal(&delivery.sacks, &3);

    return Ok(unit);
}

@test
func ignores_capital_letters() -> Result<unit, log.LineError>
{
    let delivery: log.Delivery = try log.read_line("Ada, Oats, 3");

    std.testing.assert_equal(&delivery.goods.name(), &"oats");

    return Ok(unit);
}

@test
func reports_bad_lines()
{
    let report: log.Log = log.read_log("Ada, oats, 3\nBo, hay\nCleo, hay, many");

    std.testing.assert_equal(&report.deliveries.length(), &1);
    std.testing.assert_equal(&report.problems.length(), &2);
    std.testing.assert_equal(&report.problems[0], &"Line 2: something is missing");
}

@test
func explains_what_is_missing()
{
    assert(log.read_line("Bo, hay") matches Error(Incomplete));
}
```

And this is `src/log.bray`:

```bray
module log;

using core.numeric;
using core.string;
using std.collection;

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

`bray test` prints:

```text
Running 4 tests
   ✓ Passed                deliveries/tests::tests.explains_what_is_missing 5.744 ms
   ✓ Passed                deliveries/tests::tests.ignores_capital_letters  6.333 ms
   ✓ Passed                deliveries/tests::tests.reads_a_line             6.475 ms
   ✓ Passed                deliveries/tests::tests.reports_bad_lines        5.655 ms
   ✓ Finished              4 passed, 0 failed                               6.797 ms
```

## Exercises

1. Write a test for `count_sacks` in which one customer has two orders.
2. Write a test for `Ada, oats, -3`. What do you want to happen? Make it happen.
3. Test the library `scale`, too. Can you compare the result of `scale.units.pounds(10)` with `22.046`?

<details>
<summary>Solutions</summary>

**Exercise 1.** `read_log` can create the list for you:

```bray
@test
func adds_up_the_sacks_of_a_customer()
{
    let report: log.Log = log.read_log("Ada, oats, 3\nBo, hay, 2\nAda, hay, 4");
    let totals: std.collection.OrderedMap<string, i32> = log.count_sacks(&report.deliveries);

    std.testing.assert_equal(std.testing.assert_present(totals.get(&"Ada")), &7);
}
```

It needs `using std.collection;` at the top of the file.

**Exercise 2.** If you did the first exercise in part 7, you already have the variant `NoSacks`, and only the test is missing:

```bray
@test
func rejects_orders_without_sacks()
{
    assert(log.read_line("Ada, oats, -3") matches Error(NoSacks));
}
```

**Exercise 3.** You can, and it may even work. But numbers with a decimal point are rounded all the time, so two ways to calculate the same number can lead to two slightly different results. Check whether the result is close enough:

```bray
@test
func converts_to_pounds()
{
    let result: r64 = scale.units.pounds(10);

    assert(result > 22.04 && result < 22.05);
}
```

Put `using scale.units;` at the top of the file.

</details>

## Next up

You can now change your program without holding your breath.

Our types still have a small problem. We wrote a `name()` method for the goods, because `print_line` didn't know what to do with them. [Part 13: Say what types have in common](13-traits-and-generics.md) shows how to fix that for good, and how to write a function that works with types that don't exist yet.
