# Learn Bray, part 8: Find out who owns a value

The donkey eats a sack of oats. Then it eats the same sack again.

That's not how oats work, and everybody knows it, including the donkey. Most programming languages don't. If you hand the same value to two functions, each of them can do with it whatever it likes, and the second one finds out what the first one has left over.

Bray keeps track of who has what. Every value has exactly one owner, and the compiler knows who it is. This is the part that takes most newcomers some time, because few other languages have it. Rust is the best-known exception. We'll go slowly, and we'll use a small project of our own for it. The deliveries can wait for two chapters.

Create it next to `deliveries`, not inside of it:

```bash
cd ..
bray init stable
cd stable
```

## Copy what's easy to copy

Let's start with something boring. Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;

func main()
{
    let sacks: i32 = 3;
    let order: i32 = sacks;

    std.io.print_line(f"{sacks} and {order}");
}
```

Run `bray run`. It prints:

```text
3 and 3
```

`order` gets a copy of the number, and both names work. With `string`, `bool`, and the other simple types, it's the same. That's why we've made it to part 8 without having to talk about this.

## Hand over a sack

Now we'll use something that exists only once. Replace everything again:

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

    eat(oats);
}

func eat(pos sack: Sack)
{
    std.io.print_line(f"Eating {sack.kilograms} kg of {sack.goods}");
}
```

Run `bray run`:

```text
Eating 25 kg of oats
```

So far, so good. Now let the donkey try its luck. Write `eat(oats);` a second time below the first one, and run `bray check`:

```text
error E7035: 'oats' was already moved

at src/main.bray:19:9..19:12
   |
19 |     eat(oats);
   |         ^^^^ used here after the move
```

In `main`, the variable `oats` is the **owner** of the sack. When you pass it to `eat`, the sack **moves** to the function, and the function's parameter `sack` is the new owner. `main` has nothing left after that. The name `oats` still exists, but there's no sack behind it anymore, and the compiler won't let you use it.

That's different from what you may know. In Python and JavaScript, both names would refer to the same object, and nobody would object. In C, both functions would have a copy of the struct, and if there were a pointer inside, both would point to the same thing. Both approaches work most of the time. The rest of the time, a part of your program changes something, and another part is surprised.

Remove the second `eat(oats);`.

## See where values move

Calling a function isn't the only way to give something away. An assignment does it, too:

```bray
let breakfast: Sack = oats;
```

After this line, `breakfast` owns the sack, and `oats` is empty-handed. Putting a value into a field of another struct moves it there, and `return` moves it to the caller. The idea is always the same. There's one sack, and it's in one place.

The compiler also thinks about loops and decisions. Replace `eat(oats);` in `main` with:

```bray
for _ in 0..3
{
    eat(oats);
}
```

Run `bray check`:

```text
error E7035: 'oats' was already moved

at src/main.bray:20:13..20:16
   |
20 |         eat(oats);
   |             ^^^^ used here after the move
```

There's only one line that gives the sack away, but it runs three times. In the second round, the sack is gone. Some people look at this error for a while before they see it. Change it back to a single `eat(oats);`.

If you give a value away in an `if`, Bray assumes the worst for everything that follows. Maybe the donkey was hungry, and maybe it wasn't. After the `if`, you can't rely on the sack still being there, so you can't use it.

## Know when a value ends

If every value has exactly one owner, something useful follows from it. When the owner goes away and hasn't passed the value on, nobody can need it anymore. So that's when Bray cleans it up.

You can watch that happen. Add a `destruct` to the struct. Bray runs it when a sack comes to its end:

```bray
struct Sack
{
    goods: string;
    mut kilograms: i32 = 25;

    destruct()
    {
        std.io.print_line(f"The sack of {self.goods} is empty");
    }
}
```

And change `main`:

```bray
func main()
{
    let oats: Sack =
    {
        goods = "oats",
    };

    let apples: Sack =
    {
        goods = "apples",
        kilograms = 5,
    };

    eat(oats);

    std.io.print_line("Back in the barn");
}
```

Run `bray run`:

```text
Eating 25 kg of oats
The sack of oats is empty
Back in the barn
The sack of apples is empty
```

Read that output closely, because it contains the whole chapter. `eat` owned the oats, so they ended when `eat` was done, before `main` even continued. `main` still owned the apples, so they ended together with `main`. Nobody had to write a line for it, and it always happens in the same place.

For a sack, that's a nice trick. For memory, files, and network connections, it's the reason why this idea exists. Programs in C have to give back their memory by hand. If you forget it, the memory is lost, and if you do it twice, strange things happen, and anybody who wants to attack your program will be delighted. JavaScript and Java have a **garbage collector**, which walks through your memory now and then and looks for things that nobody needs. That's comfortable, but you never know when it comes, and it only knows about memory. An open file isn't its problem. Python mixes both ideas. It counts who is still using a value, every time and while the program runs, and it has a garbage collector for the cases in which counting isn't enough.

Bray does neither of those. The compiler knows where each value ends, so it puts the cleanup there.

You'll rarely write a `destruct` yourself. We'll get back to it in part 14, when there's something real to clean up. Remove it again, and run `bray run`. The program still works, but now the compiler warns you that nobody reads `apples`. It's right, and we'll do something about it in a moment.

## Ask for a copy

Sometimes a type is just a bit of data, and a copy is perfectly fine. You can say so. Add this type above `main`:

```bray
@parts(Copyable)
struct Label
{
    customer: string;
    kilograms: i32;
}
```

And this to the end of `main`:

```bray
let label: Label =
{
    customer = "Ada",
    kilograms = 25,
};

let spare: Label = label;

std.io.print_line(f"{label.customer} and {spare.customer}");
```

Run `bray run`. The last line is:

```text
Ada and Ada
```

`@parts(Copyable)` tells Bray that a label can be copied by copying its parts. From then on, it behaves like a number. An assignment gives you a second one, and both are yours.

This works only if all the parts can be copied. If you put a `Sack` into the label, the compiler refuses, because copying the label would mean copying the oats. If only.

Why do you have to ask for it? Bray could work out by itself which structs have simple parts. But then it would be an accident whether your type can be copied. One day, you'd add a field that can't be, and code all over the place would stop compiling. Like this, it's a decision, and it's written above the type.

> **Note:** Large things such as lists can be duplicated as well, but never by an assignment. You have to call `clone()` for it. Copying a million entries takes time, and you should be able to see where your program spends it.

## Get it back

What if the donkey only wants to weigh a sack, and not eat it? With what we know so far, the function could take the sack and give it back afterward. Add this function:

```bray
func weigh(pos sack: Sack) -> Sack
{
    std.io.print_line(f"The {sack.goods} weigh {sack.kilograms} kg");

    return sack;
}
```

And use it at the end of `main`:

```bray
let weighed: Sack = weigh(apples);

eat(weighed);
```

Run `bray run`. The new lines are:

```text
The apples weigh 5 kg
Eating 5 kg of apples
```

It works. The sack moves into the function and back out again, and there's always one owner. But it's a strange way to use a scale. You hand over your apples, and then you need a new name for the same apples when you get them back. With two sacks, the function would have to return two values.

What we'd like to say is "have a look, but it stays mine". That's what the next part is about.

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

@parts(Copyable)
struct Label
{
    customer: string;
    kilograms: i32;
}

func main()
{
    let oats: Sack =
    {
        goods = "oats",
    };

    let apples: Sack =
    {
        goods = "apples",
        kilograms = 5,
    };

    eat(oats);

    std.io.print_line("Back in the barn");

    let label: Label =
    {
        customer = "Ada",
        kilograms = 25,
    };

    let spare: Label = label;

    std.io.print_line(f"{label.customer} and {spare.customer}");

    let weighed: Sack = weigh(apples);

    eat(weighed);
}

func eat(pos sack: Sack)
{
    std.io.print_line(f"Eating {sack.kilograms} kg of {sack.goods}");
}

func weigh(pos sack: Sack) -> Sack
{
    std.io.print_line(f"The {sack.goods} weigh {sack.kilograms} kg");

    return sack;
}
```

And this is what it prints:

```text
Eating 25 kg of oats
Back in the barn
Ada and Ada
The apples weigh 5 kg
Eating 5 kg of apples
```

## Exercises

1. Write a struct `Cart` that has a `Sack` as a field. Put the apples into it, and then try to eat the apples. What do you expect, and what does the compiler say?
2. Give `Sack` a method `eat` instead of the function, so that you can write `oats.eat();`. An ordinary method can be called twice, though. Put `consume` in front of `func`, and try again.
3. Put the `destruct` back into the struct. In which order do two sacks end if nobody eats them? Write down your guess before you run it.

<details>
<summary>Solutions</summary>

**Exercise 1.** The sack moves into the cart, so the name `apples` can't be used anymore:

```bray
struct Cart
{
    sack: Sack;
}
```

```bray
let cart: Cart =
{
    sack = apples,
};

eat(cart.sack);
```

You can eat the apples from the cart, as in the last line. After that, the sack is gone from the cart, too.

**Exercise 2.** A `consume func` takes the value that you call it on, just as a parameter would:

```bray
consume func eat()
{
    std.io.print_line(f"Eating {self.kilograms} kg of {self.goods}");
}
```

The second `oats.eat();` now gives you the same error as the function did.

**Exercise 3.** The last one that was created ends first:

```text
The sack of apples is empty
The sack of oats is empty
```

It's like stacking things. What you put down last is on top. It also makes sense for another reason. A value can use the ones that were there before it, so those have to last longer.

</details>

## Next up

You now know the most unusual idea in Bray. Every value has one owner, giving it away moves it, and it ends with its owner.

[Part 9: Lend a value](09-borrowing.md) completes it. You'll learn how to let others look at your things, and even change them, and still have them in the evening.
