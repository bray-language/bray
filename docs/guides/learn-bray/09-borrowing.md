# Learn Bray, part 9: Lend a value

In [part 8](08-ownership.md), we gave a sack away and got it back, only to find out how much it weighs. Nobody would use a scale like that. You put the sack on it, you read the number, and it never stops being your sack.

In Bray, that's called **borrowing**. Somebody can use a value for a while without owning it. In this part, we'll lend sacks to look at, we'll lend sacks to change, and we'll find out why you can't do both at the same time.

We'll stay in the `stable` project. Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;

struct Sack
{
    goods: string;
    mut kilograms: i32 = 25;
}

func main()
{
    let oats: Sack =
    {
        goods = "oats",
    };

    weigh(oats);
}

func weigh(pos sack: &Sack)
{
    std.io.print_line(f"The {sack.goods} weigh {sack.kilograms} kg");
}
```

## Lend it to look at

The type of the parameter is `&Sack` now, with an `&` in front of it. It means "a borrowed sack". The function can look at it, but it doesn't get it. It also doesn't return it, because there's nothing to return. Run `bray check`:

```text
error E7001: expected &app.Sack, but found app.Sack

at src/main.bray:18:11..18:14
   |
18 |     weigh(oats);
   |           ^^^^ this expression has the incompatible type
   > help: Write `&oats` to lend the value.
```

The function wants to borrow a sack, and we're still giving ours away. The help says what to do. Change the call, and weigh the oats twice while we're at it:

```bray
weigh(&oats);
weigh(&oats);
```

Run `bray run`:

```text
The oats weigh 25 kg
The oats weigh 25 kg
```

After the function has returned, the loan is over, and `main` still has its oats.

You have to write the `&` in both places. In the function, it says what the function needs. In the call, it says what you're about to do with your sack. When you read `eat(oats)` and `weigh(&oats)` in a program that you've never seen before, you know which of them leaves you without oats. You don't have to look up either of them.

## Lend it to change

With `&`, the borrower can only look. Add a function that takes something out of the sack:

```bray
func feed(pos sack: &Sack, kilograms: i32)
{
    sack.kilograms -= kilograms;
}
```

Run `bray check`:

```text
error E7037: 'sack.kilograms' can't be changed here, because the code has no mutable access to it

at src/main.bray:29:5..29:18
   |
29 |     sack.kilograms -= kilograms;
   |     ^^^^^^^^^^^^^^ this needs mutable access
   > help: Declare the binding, parameter or method with `mut`, as in `let mut name`, `case ?mut name` or `mut func`, or take a `&mut` borrow instead of a shared one.
```

If you want to let somebody change your value, both sides have to agree to it. The function asks for `&mut Sack`:

```bray
func feed(pos sack: &mut Sack, kilograms: i32)
{
    sack.kilograms -= kilograms;
}
```

And the caller writes `&mut` as well. The sack itself also has to be something that can change, so `oats` needs a `mut`. This is the new `main`:

```bray
func main()
{
    let mut oats: Sack =
    {
        goods = "oats",
    };

    weigh(&oats);
    feed(&mut oats, kilograms = 5);
    weigh(&oats);
}
```

Run `bray run`:

```text
The oats weigh 25 kg
The oats weigh 20 kg
```

In many languages, a function can change any object that you pass to it, and you have to read the function to find out whether it does. Here, the line with `&mut` is the only one of the three that can have changed the sack.

You already know these three ways of using a value from the methods in part 5. A `func` borrows `self` to look at it. A `mut func` borrows it to change it. And a `consume func`, from the exercises in part 8, takes it. When you call a method, you don't write the `&`, because the method has already said what it needs.

## Look or change, but not both

Here comes the rule that makes this safe. It sounds strict, but it's how you'd treat a real sack. Any number of people can look at it at the same time. But while somebody changes it, nobody else can look at it, let alone change it, too.

To see what it protects us from, we need somebody who keeps looking for a while. Add a function that compares two sacks:

```bray
func heavier(pos left: &Sack, pos right: &Sack) -> &Sack
{
    if left.kilograms >= right.kilograms
    {
        return left;
    }

    return right;
}
```

It returns a borrowed sack, and not a new one. It's one of the two that we've lent it. Use it at the end of `main`:

```bray
let mut apples: Sack =
{
    goods = "apples",
    kilograms = 18,
};

let best: &Sack = heavier(&oats, &apples);

feed(&mut oats, kilograms = 10);
weigh(best);
```

Before you run it, think about what the last line should print. `best` was the sack of oats with 20 kg, and the donkey has just eaten ten of them. Is `best` still the heavier one? Run `bray check`:

```text
error E7036: 'oats' can't be mutably borrowed while a borrow of it is in use

at src/main.bray:30:15..30:18
   |
30 |     feed(&mut oats, kilograms = 10);
   |               ^^^^ used here while the borrow is still needed
   > help: Make this access after the last use of the borrow, or work on a copy of the value.
```

Bray doesn't let it come to that. `best` still looks at the oats, because the last line needs it, so nobody may change them in the meantime. In most languages, this program compiles and tells you that the heavier sack weighs 10 kg, right next to one with 18.

The apples are lent out as well, by the way. The first line of `heavier` says that it returns a borrowed sack, but not which one, and Bray doesn't look any further than that line. So it assumes that the result can be either of the two, and nobody may change them while `best` is in use. Rust makes you write down such a connection in cases like this. In Bray, you only have to write something if the result borrows less than that.

The fix is to use `best` before the change. Swap the last two lines:

```bray
weigh(best);
feed(&mut oats, kilograms = 10);
```

Run `bray run`. The new line is:

```text
The oats weigh 20 kg
```

Notice that you didn't have to return or close anything. A loan is over after its last use, and the compiler can see where that is.

> **Note:** This rule matters even more when a program does several things at once. Two threads that change the same value at the same time are one of the nastiest bugs in programming, because the program works on your computer and fails on somebody else's. In Bray, that's the same error as the one above.

## Don't lend what you won't have

Somebody who lends you a sack has to stay around at least as long as you're using it. Add this function:

```bray
func fresh_sack() -> &Sack
{
    let hay: Sack =
    {
        goods = "hay",
    };

    return &hay;
}
```

Run `bray check`:

```text
error E7113: this value borrows storage that ends before it does

at src/main.bray:61:5..61:15
   |
61 |     return &hay;
   |     ^^^^^^^^^^^ the value is still needed after the storage has ended
   > help: Use the value while the storage exists, keep the storage in an enclosing scope, or give away a value that borrows nothing from it.
```

`hay` belongs to `fresh_sack`, so it ends when the function returns. The caller would borrow a sack that no longer exists. In C, this compiles, and it may even work for a few weeks.

The function has made the sack, so it should give it away. Remove both `&`, and it's fine:

```bray
func fresh_sack() -> Sack
{
    let hay: Sack =
    {
        goods = "hay",
    };

    return hay;
}
```

Use it at the end of `main`:

```bray
weigh(&fresh_sack());
```

Run `bray run`. The new line is:

```text
The hay weigh 25 kg
```

The grammar is a bit off, but the ownership is perfect.

## Borrow a number

You can borrow any value, including a plain number. For numbers that you only read, it's rarely worth it, because a copy is just as good. But if you want a function to change a number for you, you need `&mut`. Add this function:

```bray
func count_up(pos visits: &mut i32)
{
    visits += 1;
}
```

Run `bray check`:

```text
error E7001: expected i32, but found &mut i32

at src/main.bray:68:5..68:10
   |
68 |     visits += 1;
   |     ^^^^^^ this expression has the incompatible type
   > help: Write `visits.*` to use the value behind the borrow.
```

`visits` isn't a number. It's a borrowed number, so it leads you to a number that belongs to somebody else. To get to the value itself, write `.*` after the name:

```bray
func count_up(pos visits: &mut i32)
{
    visits.* += 1;
}
```

For structs, you didn't need it, because `sack.kilograms` can only mean one thing. You need it when you want the whole value behind the borrow. Try it at the end of `main`:

```bray
let mut visits: i32 = 0;

count_up(&mut visits);
count_up(&mut visits);

std.io.print_line(f"The donkey has been here {visits} times");
```

Run `bray run`. The new line is:

```text
The donkey has been here 2 times
```

## Recognize a view

In part 7, we used `trim()` to remove the spaces around a text, and we had to call `to_string()` on the result. Now you can see why.

`trim()` doesn't create a new text. It gives you a borrowed part of the old one, a view that begins a little later and ends a little earlier. Its type is `core.string.TextSlice`. That costs almost nothing, no matter how long the text is. But it's a borrow, so it can't outlive the text that it looks at. When you want to keep the part for longer, `to_string()` makes a text of its own.

We'll see the same idea with lists in the next part. Whenever something in Bray gives you a part of something larger without copying it, you're borrowing.

## Choose what to ask for

When you write a function, you have to decide how it gets its values. Here's a simple way to do it:

| The function wants to | The parameter is | The caller writes |
| --- | --- | --- |
| look at it | `&Sack` | `weigh(&oats)` |
| change it | `&mut Sack` | `feed(&mut oats, kilograms = 5)` |
| keep it, or use it up | `Sack` | `eat(oats)` |

Start at the top and go down only if you have to. For numbers, `bool`, and `string`, use the plain type. They're copied anyway, and copying a `string` is cheap, no matter how long the text is.

## Check the finished program

This is the whole program:

```bray
module app;

using std.io;

struct Sack
{
    goods: string;
    mut kilograms: i32 = 25;
}

func main()
{
    let mut oats: Sack =
    {
        goods = "oats",
    };

    weigh(&oats);
    feed(&mut oats, kilograms = 5);
    weigh(&oats);

    let mut apples: Sack =
    {
        goods = "apples",
        kilograms = 18,
    };

    let best: &Sack = heavier(&oats, &apples);

    weigh(best);
    feed(&mut oats, kilograms = 10);

    weigh(&fresh_sack());

    let mut visits: i32 = 0;

    count_up(&mut visits);
    count_up(&mut visits);

    std.io.print_line(f"The donkey has been here {visits} times");
}

func weigh(pos sack: &Sack)
{
    std.io.print_line(f"The {sack.goods} weigh {sack.kilograms} kg");
}

func feed(pos sack: &mut Sack, kilograms: i32)
{
    sack.kilograms -= kilograms;
}

func heavier(pos left: &Sack, pos right: &Sack) -> &Sack
{
    if left.kilograms >= right.kilograms
    {
        return left;
    }

    return right;
}

func fresh_sack() -> Sack
{
    let hay: Sack =
    {
        goods = "hay",
    };

    return hay;
}

func count_up(pos visits: &mut i32)
{
    visits.* += 1;
}
```

And this is what it prints:

```text
The oats weigh 25 kg
The oats weigh 20 kg
The oats weigh 20 kg
The hay weigh 25 kg
The donkey has been here 2 times
```

## Exercises

1. Write a function `move_over` that takes a number of kilograms out of one sack and puts them into another one. Use it to move 3 kg from the apples to the oats.
2. Call `move_over` with the oats twice. What could go wrong in a language that allows it?
3. Turn `feed` into a method of `Sack`. Which kind of method does it have to be, and what does the call look like?

<details>
<summary>Solutions</summary>

**Exercise 1.** Both sacks change, so both are `&mut`:

```bray
func move_over(from: &mut Sack, to: &mut Sack, kilograms: i32)
{
    from.kilograms -= kilograms;
    to.kilograms += kilograms;
}
```

```bray
move_over(from = &mut apples, to = &mut oats, kilograms = 3);
```

This is a good place for parameters without `pos`. If you could write `move_over(&mut apples, &mut oats, 3)`, you'd have to look up who gets the apples.

**Exercise 2.** The compiler says that `oats` can't be mutably borrowed while a borrow of it is in use. In this small function, nothing bad would happen. But imagine one that empties the first sack completely, bit by bit, and puts everything into the second one. If both are the same sack, it never gets empty.

**Exercise 3.** It changes the sack, so it's a `mut func`:

```bray
mut func feed(kilograms: i32)
{
    self.kilograms -= kilograms;
}
```

```bray
oats.feed(kilograms = 5);
```

There's no `&mut` in the call. The method has already said that it changes the sack, and `oats` has to be a `let mut`.

</details>

## Next up

That was the hardest part of the language. You can give values away, and you can lend them. From here on, these two ideas will show up everywhere, and you'll soon stop noticing them.

In [Part 10: Keep many values in lists and maps](10-lists-and-maps.md), we return to the deliveries. There are finally enough of them to need a list.
