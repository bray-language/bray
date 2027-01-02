# Learn Bray, part 14: Clean up, and do several things at once

A cart has to be unloaded at the end of the day, and somebody has to close the barn door. If you forget it, nothing happens right away. You'll find out in the morning.

Programs have such chores, too. They open files and connections, and they have to close them again. In this part, we'll write a file, and we'll see how Bray makes sure that it's closed. After that, we'll start several deliveries at the same time, and see who makes sure that all of them come home.

## Save the report

We'll continue with the program from [part 13](13-traits-and-generics.md). Right now, the number of sacks for each customer shows up on the screen and is gone. Let's write it into a file.

In `src/files.bray`, add `using std.collection;` above `using std.fs;`. Then add these two functions to the end of the file:

```bray
func save_lines(pos name: &string, lines: &std.collection.List<string>) -> Result<unit, FileError>
{
    if let ?path = std.path.Path.from_string(name)
    {
        return match write_lines(&path, lines = lines)
        {
            case Ok(_) { yield Ok(unit); }
            case Error(reason) { yield Error(Refused(reason)); }
        };
    }

    return Error(BadName);
}

internal func write_lines(pos path: &std.path.Path, lines: &std.collection.List<string>) -> Result<unit, std.io.IoError>
{
    let mut file: std.fs.File = try std.fs.File.open(
        path,
        options = std.fs.OpenOptions(
            access = std.fs.FileAccess.Write,
            creation = std.fs.FileCreation.CreateOrTruncate,
        ),
    );

    for line in lines.*
    {
        try file.write_all(line.as_bytes());
        try file.write_all("\n".as_bytes());
    }

    return Ok(unit);
}
```

`save_lines` is the friendly one. It turns a name into a path, and an error from the operating system into one of ours. The work happens in `write_lines`. It opens a file for writing. `CreateOrTruncate` means that Bray creates the file if it doesn't exist, and empties it if it does. Then we write each line, followed by the character that starts a new one.

It looks complete. Run `bray check`:

```text
error E7125: ownership of std.fs.File ends while its finalization can still return an error

at src/files.bray:79:5..79:19
   |
79 |     return Ok(unit);
   |     ^^^^^^^^^^^^^^^ ownership ends here
   > help: Finish the value before this point with an operation that consumes it, such as `close()`, and handle its error, or move the value to another owner.
```

We never close the file.

Remember `destruct` from part 8. Bray runs it when a value ends, so it could close the file for us. Many languages do just that. But closing a file can fail. When you write to a file, your operating system often keeps the text in memory for a while. If the disk turns out to be full, you may hear about it when you close the file. And if that happens in some automatic cleanup, there's nobody around to hear it. Your program says that it has saved everything, and the file is half empty.

That's why a file has a cleanup that can return an error, and why a file that still needs it can't just end. Somebody has to ask for the result. Change the last line of `write_lines`:

```bray
return file.close();
```

`close` is a `consume func`. It takes the file away from you and tells you whether everything went well. You can't forget to close a file, you can't ignore the answer without saying so, and you can't write to a file that you've closed.

What about the two lines with `try`? If writing fails, the function returns early, and the file ends there as well. In that case, the compiler doesn't insist. You already have an error to deal with, and it's the more important one. Bray closes the file for you on that path.

### Borrow the barn

A file that you open, use, and close in one function is so common that there's a shorter way. It's called `with`. Replace `write_lines`:

```bray
internal func write_lines(pos path: &std.path.Path, lines: &std.collection.List<string>) -> Result<unit, std.io.IoError>
{
    let options: std.fs.OpenOptions = std.fs.OpenOptions(
        access = std.fs.FileAccess.Write,
        creation = std.fs.FileCreation.CreateOrTruncate,
    );

    return with mut file = try std.fs.File.open(path, options = options)
    {
        for line in lines.*
        {
            try file.write_all(line.as_bytes());
            try file.write_all("\n".as_bytes());
        }
    };
}
```

`with` gives you the file for the length of the block. When the block is done, it closes the file, and its value is the `Result` from closing it. If you know `with` from Python or `using` from C#, it's the same idea. There, an error from closing the file arrives as an exception. Here, it's the value of the `with`, so you can see that it's possible.

Now use it. In `src/main.bray`, replace the loop over the customers in `print_report`:

```bray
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
```

Run `bray run -- orders.txt`:

```text
Line 4: 'many' isn't a number
Line 5: something is missing
Ada pays 9
Bo pays 24
We have to ask about the price for Cleo
Ada pays 16
The sacks for each customer are in report.txt
The donkey carries 761 pounds
```

There's a new file next to `orders.txt`, and it contains:

```text
Ada: 7
Bo: 12
Cleo: 1
```

If you give the program several files, each of them overwrites the report of the one before. We'll leave that to the exercises.

> **Note:** If all you want is to write some bytes into a file, `std.fs.write(&path, bytes)` does all of that in a single call. It's the counterpart of `std.fs.read` from part 11.

## Send one donkey after the other

So far, our programs have done one thing after the other. That's a waste when most of the time is spent waiting. A program that loads ten websites doesn't work hard. It sends ten short messages, and then it waits for ten answers. It could wait for all of them at once.

Let's try that in a project of its own:

```bash
cd ..
bray init errands
cd errands
```

Replace the contents of `src/main.bray` with:

```bray
module app;

using std.io;
using std.time;

async func deliver(pos customer: string, seconds: i64) -> i64
{
    _ = await std.time.sleep_async(std.time.Duration(seconds));

    std.io.print_line(f"{customer} has the sacks");

    return seconds;
}

async func main()
{
    let ada: i64 = await deliver("Ada", seconds = 3);
    let bo: i64 = await deliver("Bo", seconds = 1);

    std.io.print_line(f"On the road for {ada + bo} seconds");
}
```

Run `bray run`, and be patient:

```text
Ada has the sacks
Bo has the sacks
On the road for 4 seconds
```

An `async func` is a function that can pause. `await` is the place where it does that. It says "I can't go on before this is done, so do something else in the meantime". Here, we wait for a clock, because we don't have a real donkey at hand. In a real program, it would be a website, a database, or another program.

`sleep_async` returns a `Result`, because even reading a clock can fail. We don't have a plan for a broken clock, so we throw that error away with `_ =`.

There's nothing else to do in the meantime, though. We wait for Ada, and then we wait for Bo, and that takes four seconds. We could have done without all those new words.

> **Note:** An `async func` doesn't start when you call it. `deliver("Ada", seconds = 3)` on its own only gives you a description of the work. It starts when you `await` it. If you forget that, the compiler warns you about a value that nobody uses.

## Send two donkeys at once

To do both at the same time, turn the work into a **task**. Replace `main`:

```bray
async func main()
{
    let first: Task<i64> = deliver("Ada", seconds = 3).start();
    let second: Task<i64> = deliver("Bo", seconds = 1).start();

    let ada: i64 = try await first.join();
    let bo: i64 = try await second.join();

    std.io.print_line(f"On the road for {ada + bo} seconds");
}
```

Run `bray run`:

```text
Bo has the sacks
Ada has the sacks
On the road for 4 seconds
```

The donkeys have been on the road for four seconds in total, but the program was done after three. Bo gets the sacks first, although we started with Ada.

`start()` sends the work on its way and gives you a `Task`. The program goes on right away. `join()` waits until the task is done, and hands you its result. The type between the angle brackets is the type of that result.

You need the `try` because a task can go wrong. If it panics, or if somebody cancels it, there's no result. `try` passes that on to you. If you'd rather deal with it yourself, leave out the `try`, and look at the outcome:

```bray
match await first.join()
{
    case Completed(seconds) { std.io.print_line(f"Back after {seconds} seconds"); }
    case Panicked(_) { std.io.print_line("The cart lost a wheel"); }
    case Cancelled { std.io.print_line("Never left the barn"); }
}
```

## Don't lose a donkey

What if nobody waits for a task? Delete the line with `second.join()` and the `+ bo` in the last line, and give Bo ten seconds. Bo's donkey is still on the road when `main` ends. Run `bray run`:

```text
Ada has the sacks
On the road for 3 seconds
```

Bo has nothing, and the program didn't wait ten seconds to find out.

A task has an owner, like every other value. Here, it's `main`. When the owner ends, it cancels the task and waits until the task has stopped. There are no tasks without an owner in Bray. In many other languages, a task that nobody waits for keeps running somewhere, or vanishes in the middle of its work, and an error in it is never seen by anyone. Here, you can look at a function and know that nothing is left behind when it returns.

If you want the result, ask for it. Put the lines back.

## Share something between tasks

Two tasks that change the same thing at the same time are trouble. Both read a 3, both add 1, and both write a 4. One sack is missing, but only sometimes, and never while you're looking.

Let's try to build that mistake. Add this function:

```bray
async func count_sack(pos total: &mut i32)
{
    total.* += 1;
}
```

And this to the end of `main`:

```bray
let mut total: i32 = 0;

let left: Task<unit> = count_sack(&mut total).start();
let right: Task<unit> = count_sack(&mut total).start();

try await left.join();
try await right.join();

std.io.print_line(f"Counted {total} sacks");
```

Run `bray check`:

```text
error E7036: 'total' can't be mutably borrowed while a borrow of it is in use

at src/main.bray:28:45..28:49
   |
28 |     let right: Task<unit> = count_sack(&mut total).start();
   |                                             ^^^^^ used here while the borrow is still needed
   > help: Make this access after the last use of the borrow, or work on a copy of the value.
```

There's no new rule for this. It's the one from part 9. While one of them has `total` to change it, nobody else gets it. Tasks borrow like everybody else, and the loan lasts until the task is done.

The best fix is usually not to share anything. Let each task count on its own and return its result, and add up the numbers when they're done, as we did with the seconds. Here, it's enough to wait for the first one before you start the second one:

```bray
let mut total: i32 = 0;

let left: Task<unit> = count_sack(&mut total).start();

try await left.join();

let right: Task<unit> = count_sack(&mut total).start();

try await right.join();

std.io.print_line(f"Counted {total} sacks");
```

Run `bray run`. The new line is:

```text
Counted 2 sacks
```

When tasks really have to share something, `std.sync.Mutex` lets one of them in at a time, and the others wait at the door. Channels pass values from one task to another. `std.thread` starts a thread of its own for work that takes a long time without ever waiting. The same rules apply to all of them. The chapter on [async and concurrency](../../language/async-and-concurrency.md) in the language specification describes them, and you can leave that for the day when you need it.

## Check the finished program

This is `src/main.bray` of the `errands` project:

```bray
module app;

using std.io;
using std.time;

async func deliver(pos customer: string, seconds: i64) -> i64
{
    _ = await std.time.sleep_async(std.time.Duration(seconds));

    std.io.print_line(f"{customer} has the sacks");

    return seconds;
}

async func main()
{
    let first: Task<i64> = deliver("Ada", seconds = 3).start();
    let second: Task<i64> = deliver("Bo", seconds = 1).start();

    let ada: i64 = try await first.join();
    let bo: i64 = try await second.join();

    std.io.print_line(f"On the road for {ada + bo} seconds");

    let mut total: i32 = 0;

    let left: Task<unit> = count_sack(&mut total).start();

    try await left.join();

    let right: Task<unit> = count_sack(&mut total).start();

    try await right.join();

    std.io.print_line(f"Counted {total} sacks");
}

async func count_sack(pos total: &mut i32)
{
    total.* += 1;
}
```

In `deliveries`, two files have changed. This is `src/files.bray`:

```bray
module files;

using std.collection;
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
        case Refused(reason) { yield f"I can't use the file: {reason}".to_string(); }
    };
}

func save_lines(pos name: &string, lines: &std.collection.List<string>) -> Result<unit, FileError>
{
    if let ?path = std.path.Path.from_string(name)
    {
        return match write_lines(&path, lines = lines)
        {
            case Ok(_) { yield Ok(unit); }
            case Error(reason) { yield Error(Refused(reason)); }
        };
    }

    return Error(BadName);
}

internal func write_lines(pos path: &std.path.Path, lines: &std.collection.List<string>) -> Result<unit, std.io.IoError>
{
    let options: std.fs.OpenOptions = std.fs.OpenOptions(
        access = std.fs.FileAccess.Write,
        creation = std.fs.FileCreation.CreateOrTruncate,
    );

    return with mut file = try std.fs.File.open(path, options = options)
    {
        for line in lines.*
        {
            try file.write_all(line.as_bytes());
            try file.write_all("\n".as_bytes());
        }
    };
}
```

And this is `src/main.bray`:

```bray
module app;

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

## Exercises

1. Write a struct `Barn` with a `destruct` that prints `The door is closed`. Create one at the beginning of `main` in `errands`. When is the door closed, and what happens if a task panics?
2. Put the names of five customers into a list, start a task for each of them, and put the tasks into a second list. Then wait for all of them.
3. In `write_lines`, replace `try` in front of the first `write_all` with `_ =`. What does that mean, and why is it a bad idea?
4. Give every file that the program reads a report of its own, such as `report-1.txt` and `report-2.txt`.

<details>
<summary>Solutions</summary>

**Exercise 1.** It's the last line of the output, because `main` owns the barn until the end:

```bray
struct Barn
{
    name: string;

    destruct()
    {
        std.io.print_line("The door is closed");
    }
}
```

If a task panics, `try` continues the panic in `main`, and the door is still closed. Bray cleans up on the way out, no matter why you leave.

**Exercise 2.** `join` takes the task, so the second loop has to take the tasks out of the list with `in move`:

```bray
let mut customers: std.collection.List<string> = std.collection.List<string>();

customers.push("Ada");
customers.push("Bo");
customers.push("Cleo");
customers.push("Dora");
customers.push("Emil");

let mut trips: std.collection.List<Task<i64>> = std.collection.List<Task<i64>>();

for customer in customers
{
    trips.push(deliver(customer.*, seconds = 1).start());
}

for trip in move trips
{
    _ = try await trip.join();
}
```

It needs `using std.collection;`. All five deliveries together take one second. The order of the lines can change each time, because all of them are done at the same moment.

**Exercise 3.** It means that you know that writing can fail, and that you don't care. The program would go on and write the next line, and the report would have a hole in it. Nobody would notice until Ada calls.

**Exercise 4.** Count the files in `main`, and hand the name of the report to `print_report`:

```bray
let mut number: i32 = 0;

for name in names.*
{
    number += 1;

    match files.read_text(name)
    {
        case Ok(text) { print_report(text, file_name = f"report-{number}.txt".to_string()); }
        case Error(error) { std.io.print_line(files.explain(error)); }
    }
}
```

`print_report` gets a second parameter, `file_name: string`, and passes `&file_name` to `save_lines`. Don't forget the sentence that it prints.

</details>

## Next up

Your program cleans up after itself, and it can wait for several things at once without losing any of them.

There's one part left. In [Part 15: Make promises that the compiler checks](15-contracts-and-trust.md), we'll finally plan the carts. We'll also close a gap that's been in our program since part 7.
