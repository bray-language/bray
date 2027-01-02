# Learn Bray, part 11: Split the program and read a file

The orders are still part of the code. Each time a customer calls, somebody has to change the program and compile it again. The donkey doesn't mind, because it gets a break, but it's no way to run a business.

In this part, the program will read its orders from a file. It's also time to put things into different files before `main.bray` becomes a place where nobody finds anything. At the end, we'll write a small library that other programs can use as well.

We'll continue with the program from [part 10](10-lists-and-maps.md).

## Move code into a module

Everything that deals with the log belongs together. Create the file `src/log.bray`, and let it start like this:

```bray
module log;

using core.numeric;
using core.string;
using std.collection;
using std.io;
```

Now move these out of `src/main.bray` and into the new file, below the `using` lines:

- `Goods`, `Delivery`, and `LineError`
- `read_log`, `count_sacks`, `read_line`, `read_sacks`, `split_line`, and `read_goods`

Do the same with the cart. We aren't using it at the moment, but we'll need it again in part 15. Create `src/carts.bray`, start it with `module carts;`, and move `CART_SIZE` and `Cart` there.

Every file that you've written so far started with `module app;`, and now you can see what it's for. A **module** is a group of declarations with a name. The name comes from that line, and not from the name of the file. It's still a good idea to use the same one for both. Your colleagues will thank you, and so will you in three months.

In `main.bray`, only `LOG`, `main`, and `print_bill` are left. Run `bray check`, and you'll get a whole list of errors. The first one is:

```text
error E6001: could not resolve 'Delivery'

at src/main.bray:32:32..32:39
   |
32 | func print_bill(pos delivery: &Delivery)
   |                                ^^^^^^^^ name reference

error E6001: could not resolve 'Delivery'

at src/main.bray:19:41..19:48
   |
19 |     let deliveries: std.collection.List<Delivery> = read_log(LOG);
   |                                         ^^^^^^^^ name reference

error E6001: could not resolve 'count_sacks'

at src/main.bray:26:30..26:40
   |
26 |     for (customer, sacks) in count_sacks(&deliveries)
   |                              ^^^^^^^^^^^ selection fails here

error E7002: cannot infer the type of this call

at src/main.bray:34:11..34:26
   |
34 |     match delivery.total()
   |           ^^^^^^^^^^^^^^^^ this expression has no determined type
   > help: provide a type annotation or use the expression where an expected type is known

error E7002: cannot infer the type of this borrow

at src/main.bray:36:44..36:60
   |
36 |         case ?total { std.io.print_line(f"{delivery.customer} pays {total}"); }
   |                                            ^^^^^^^^^^^^^^^^^ this expression has no determined type
   > help: provide a type annotation or use the expression where an expected type is known

error E7002: cannot infer the type of this borrow

at src/main.bray:37:77..37:93
   |
37 | ...e none { std.io.print_line(f"We have to ask about the price for {delivery.customer}"); }
   |                                                                     ^^^^^^^^^^^^^^^^^ this expression has no determined type
   > help: provide a type annotation or use the expression where an expected type is known
```

Bray doesn't know what a `Delivery` is, because it lives in another module now. Just like with `std.io`, we have to say that we use the module, and then write its name in front of everything that comes from it. Replace the `using` lines at the top of `main.bray`:

```bray
using log;
using std.collection;
using std.io;
```

Then change `Delivery` to `log.Delivery` in two places, and put `log.` in front of `read_log` and `count_sacks`. This is what the file looks like when you're done, apart from `LOG`:

```bray
func main()
{
    let deliveries: std.collection.List<log.Delivery> = log.read_log(LOG);

    for delivery in deliveries
    {
        print_bill(delivery);
    }

    for (customer, sacks) in log.count_sacks(&deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }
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

Run `bray run`. It prints the same as before, and that's the best that you can say about moving code around.

You never have to tell Bray which files belong to your program. It takes all the files in `src`. And you never have to wonder where a name comes from. In some languages, one line at the top brings in a hundred names, and you find out who's who by trial and error. In Bray, `log.read_log` says it each time.

## Read a file

Let's get rid of `LOG`. Create a file with the name `orders.txt` in the project folder, next to `src`:

```text
Ada, oats, 3
Bo, hay, 12
Cleo, rope, 1
Ada, carrots, many
Bo, hay
Ada, carrots, 4
```

Reading a file can go wrong in more ways than you'd like, so we'll put it into a module of its own. Create `src/files.bray`:

```bray
module files;

using std.fs;
using std.io;
using std.path;

union FileError
{
    BadName;
    NotText;
    Refused(pos reason: std.io.IoError);
}

func read_text(pos name: &std.path.NativeText) -> Result<string, FileError>
{
    if let ?path = std.path.Path.from_native(name.clone())
    {
        return match consume std.fs.read(&path)
        {
            case Ok(bytes) { yield decode(bytes.as_slice()); }
            case Error(reason) { yield Error(Refused(reason)); }
        };
    }

    return Error(BadName);
}

internal func decode(pos bytes: &[u8]) -> Result<string, FileError>
{
    if let Ok(text) = string.from_utf8(bytes)
    {
        return Ok(text);
    }

    return Error(NotText);
}

func explain(pos error: FileError) -> string
{
    return match error
    {
        case BadName { yield "That's not a file name"; }
        case NotText { yield "That's not a text file"; }
        case Refused(reason) { yield f"I can't open the file: {reason}".to_string(); }
    };
}
```

Most of this is made of things that you know. Let's go through the rest.

The name of a file isn't always proper text. Windows and Linux have different rules for it, and both of them allow names that no keyboard can produce. A `NativeText` is a name in the form that your operating system uses, and a `std.path.Path` is one that can be used as a path. `from_native` wants to own the name, and we've only borrowed it, so we give it a copy with `clone()`.

`std.fs.read` reads the whole file. What's in a file are bytes, and a byte is a small number between 0 and 255. They may be a text, a photo, or a spreadsheet. `string.from_utf8` checks whether they're a text, and returns an error if they aren't. Its parameter is a `&[u8]`, which is a **slice**. It's a view into a list, like a `TextSlice` is a view into a text.

`FileError` names the three things that can happen. The last one means that the operating system has refused, for example because the file doesn't exist, and it carries the reason. `explain` turns each of them into a sentence. A text with an `f` in front of it is a recipe for a text. Printing it uses the recipe directly. If you want to keep the result, `to_string()` has to cook it first.

There's also a new word in front of `decode`. `internal` says that this function is a detail of our program. Inside of it, everybody can still use it. We'll see what it does for others in a moment.

## Ask which file

How does the program know which file to read? We'll tell it when we start it. In `main.bray`, delete `LOG`, replace the `using` lines, and replace `main` with these two functions:

```bray
using files;
using log;
using std.collection;
using std.io;
using std.process;
```

```bray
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
    let deliveries: std.collection.List<log.Delivery> = log.read_log(text);

    for delivery in deliveries
    {
        print_bill(delivery);
    }

    for (customer, sacks) in log.count_sacks(&deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }
}
```

`std.process.arguments()` gives you the words that somebody has typed after the name of the program. With `bray run`, write them after two dashes:

```bash
bray run -- orders.txt
```

It prints what we've seen before:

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

Try a file that doesn't exist:

```bash
bray run -- nope.txt
```

```text
I can't open the file: not found (error 2)
```

The number comes from your operating system and can be a different one on yours. And without a file, a plain `bray run` prints:

```text
Which file should I read?
```

From now on, new orders need a text editor and no compiler. You can even give the program several files at once.

> **Note:** `bray run` is for you, and not for your customers. The finished program is in the `build` folder, and `bray run` tells you where. You can copy it and start it like any other program. With `bray build --release`, the compiler takes more time and makes it faster.

## Share code between programs

A customer from overseas wants to know the weight in pounds. We could write a function for it. But we'll need it in other programs as well, and copying it from one program to the next is how mistakes learn to travel. So let's make a library.

Our project consists of a single **package**. A package is a folder with a `bray-package.json` in it, and it's the unit in which you share code. `bray init` wrote that file for you, along with `bray-workspace.json`, which lists the packages of your project. Now we have to change both of them.

Create the folder `scale/src` inside of your project, and a file `scale/src/units.bray`:

```bray
module units;

internal const POUNDS_PER_KILOGRAM: r64 = 2.2046;

func pounds(pos kilograms: i32) -> r64
{
    return kilograms as r64 * POUNDS_PER_KILOGRAM;
}
```

Every package describes itself. Create `scale/bray-package.json`:

```json
{
  "format": 1,
  "identity": "scale",
  "version": {
    "workspace": true
  },
  "features": [],
  "source_roots": [
    {
      "name": "main",
      "path": "src"
    }
  ],
  "products": [
    {
      "name": "units",
      "kind": "library",
      "source_roots": [
        "main"
      ],
      "dependencies": [],
      "outputs": [
        "package_interface",
        "package_implementation",
        "static_library"
      ]
    }
  ]
}
```

It's a lot of text for one function, but it only says three things. The package is called `scale`. Its code is in `src`. And it makes a library with the name `units`, for which Bray writes three files that other packages need.

Next, tell the project about it. In `bray-workspace.json`, add a second entry to `packages`, so that it looks like this:

```json
"packages": [
  {
    "path": ".",
    "role": "root",
    "features": []
  },
  {
    "path": "scale",
    "role": "vendored",
    "features": []
  }
]
```

The `root` is the package that this project is about. `vendored` is for packages that it only uses.

Finally, our program has to say that it needs the library. In the `bray-package.json` of the project itself, replace the line `"dependencies": [],` with:

```json
"dependencies": [
  {
    "package": "scale",
    "product": "units"
  }
],
```

That's the paperwork. The [project manifest reference](../../tools/project-manifests.md) explains every entry in these files, should you ever need the rest of them.

Now use the library. Add this line below `using log;` in `main.bray`:

```bray
using scale.units;
```

The name of the package comes first, and the name of the module comes second. Then replace `print_report`:

```bray
func print_report(pos text: string)
{
    let deliveries: std.collection.List<log.Delivery> = log.read_log(text);
    let mut kilograms: i32 = 0;

    for delivery in deliveries
    {
        print_bill(delivery);

        kilograms += delivery.weight();
    }

    for (customer, sacks) in log.count_sacks(&deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }

    std.io.print_line(f"The donkey carries {scale.units.pounds(kilograms): precision = 0} pounds");
}
```

Run `bray run -- orders.txt`. The new line is:

```text
The donkey carries 761 pounds
```

`precision = 0` in the text rounds the number to a whole one. Nobody weighs hay to four decimal places.

### Keep out, or at least knock

`POUNDS_PER_KILOGRAM` is `internal`. Print `scale.units.POUNDS_PER_KILOGRAM` in `main.bray` instead of the pounds, and Bray says:

```text
error E6003: name 'POUNDS_PER_KILOGRAM' is not visible here

at src/main.bray:46:57..46:75
   |
46 | ...int_line(f"The donkey carries {scale.units.POUNDS_PER_KILOGRAM: precision = 0} pounds");
   |                                               ^^^^^^^^^^^^^^^^^^^ name reference
```

It's a detail of the library. Whoever wrote it may want to change it one day without asking you. Most languages would leave it at that, and a closed door is a closed door.

Bray has a door, but not a lock. If you need something internal, you can write `using internal scale.units.POUNDS_PER_KILOGRAM;` at the top of your module. Then it works, and it's your own responsibility. If the next version of the library breaks your program, you can't say that nobody told you. You can do almost anything in Bray. You just can't do it by accident.

Change the line back before you go on.

## Check the finished program

The program consists of several files now. This is `src/main.bray`:

```bray
module app;

using files;
using log;
using scale.units;
using std.collection;
using std.io;
using std.process;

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
    let deliveries: std.collection.List<log.Delivery> = log.read_log(text);
    let mut kilograms: i32 = 0;

    for delivery in deliveries
    {
        print_bill(delivery);

        kilograms += delivery.weight();
    }

    for (customer, sacks) in log.count_sacks(&deliveries)
    {
        std.io.print_line(f"{customer}: {sacks}");
    }

    std.io.print_line(f"The donkey carries {scale.units.pounds(kilograms): precision = 0} pounds");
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

This is `src/log.bray`:

```bray
module log;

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

union LineError
{
    Incomplete;
    NotANumber(pos text: string);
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
    return match text
    {
        case "oats" { yield Oats; }
        case "hay" { yield Hay; }
        case "carrots" { yield Carrots; }
        case _ { yield Other(text); }
    };
}
```

And this is `src/carts.bray`:

```bray
module carts;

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
```

`src/files.bray` and `scale/src/units.bray` haven't changed since you created them. With the `orders.txt` from above, `bray run -- orders.txt` prints:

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
The donkey carries 761 pounds
```

## Exercises

1. Give the library a second function that turns pounds into kilograms.
2. The program doesn't tell you which of several files it's reading. Print the name of the file before its report. What does `print_line` say to a `NativeText`?
3. Customers can put an empty line into the file, and the program complains about it. Skip lines that are empty or consist only of spaces.

<details>
<summary>Solutions</summary>

**Exercise 1.** Divide instead of multiplying:

```bray
func kilograms(pos pounds: r64) -> r64
{
    return pounds / POUNDS_PER_KILOGRAM;
}
```

**Exercise 2.** It prints it without any complaints. If the name contains something that isn't text, it prints a replacement character for it:

```bray
std.io.print_line(name);
```

**Exercise 3.** `trim` removes the spaces, and if nothing is left, the line was empty. This goes into the loop of `read_log`, below the line that counts:

```bray
if line.trim().is_empty()
{
    continue;
}
```

It has to be below the count. Otherwise, the numbers of all the lines that follow would be wrong.

</details>

## Next up

The program has a place for everything, it reads real files, and it shares a library with programs that don't exist yet.

It's also large enough for a change in one place to break something in another. [Part 12: Test your program](12-tests.md) makes sure that you hear about it before the customers do.
