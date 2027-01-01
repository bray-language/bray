#if BRAY_WORKLOAD == 10 || BRAY_WORKLOAD == 14 || BRAY_WORKLOAD == 32 || BRAY_WORKLOAD == 33
#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <coroutine>
#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <deque>
#include <exception>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <thread>
#include <utility>
#include <vector>

// Runs tasks with the promises that Bray makes. Any worker thread can run a task, an exception reaches the one who
// joins it, a task can be cancelled while it waits, and work that blocks a thread doesn't keep other tasks from
// running.
namespace tasks
{

struct Cancelled
{
};

// The part of a task that doesn't depend on its result.
struct Control
{
    enum State : std::uint8_t
    {
        waiting,
        ready,
        running,
        woken,
        ended
    };

    std::atomic<std::uint8_t> state{ready};
    std::atomic<bool> cancelled{false};
    std::atomic<std::uint32_t> owners{2};
    // The innermost coroutine, which continues when the task runs.
    std::coroutine_handle<> current;
    std::coroutine_handle<> frame;
    std::exception_ptr failure;

    std::mutex mutex;
    bool has_outcome = false;
    Control* waiter = nullptr;

    virtual ~Control() = default;

    void release()
    {
        if (owners.fetch_sub(1, std::memory_order_acq_rel) == 1)
            delete this;
    }
};

// Worker threads with one queue each. A worker without tasks takes those of another one.
class Workers
{
  public:
    explicit Workers(std::size_t count) : queues_(count), resting_(count)
    {
    }

    // Adds a task that runs before the others of its worker.
    void push(Control* task)
    {
        auto& queue = queues_[own == none ? 0 : own];

        {
            const std::lock_guard lock{queue.mutex};

            queue.tasks.push_front(task);
        }

        wake_one();
    }

    // Adds the task whose turn has just ended on this worker after the others. False means that there are none, so the
    // task can have the next turn at once.
    bool push_last(Control* task)
    {
        {
            const std::lock_guard lock{queues_[own].mutex};

            if (queues_[own].tasks.empty())
                return false;

            queues_[own].tasks.push_back(task);
        }

        wake_one();

        return true;
    }

    // Lets this worker run work that blocks it if another worker can run the tasks meanwhile.
    bool block()
    {
        if (blocked_.fetch_add(1) + 1 == queues_.size())
        {
            blocked_.fetch_sub(1);

            return false;
        }

        bool has_tasks = false;

        {
            const std::lock_guard lock{queues_[own].mutex};

            has_tasks = !queues_[own].tasks.empty();
        }

        if (has_tasks)
            wake_one();

        return true;
    }

    void unblock()
    {
        blocked_.fetch_sub(1);
    }

    void close()
    {
        std::vector<std::thread> threads;

        {
            const std::lock_guard lock{mutex_};

            closed_ = true;
            threads = std::move(threads_);
        }

        available_.notify_all();

        for (auto& thread : threads)
            thread.join();
    }

  private:
    // The tasks of one worker. Queues don't share a cache line, because each belongs to another thread.
    struct alignas(128) Queue
    {
        std::mutex mutex;
        std::deque<Control*> tasks;
    };

    static constexpr std::size_t none = static_cast<std::size_t>(-1);
    // How often a worker looks for work of the others before it waits.
    static constexpr int searches = 64;

    static inline thread_local std::size_t own = none;

    void wake_one()
    {
        if (searching_.load() > 0 || resting_.load() == 0)
            return;

        std::size_t idle = 0;

        if (!searching_.compare_exchange_strong(idle, 1))
            return;

        std::unique_lock lock{mutex_};

        if (waiting_ > woken_)
        {
            ++woken_;
            resting_.fetch_sub(1);
            lock.unlock();
            available_.notify_one();
        }
        else if (threads_.size() < queues_.size() && !closed_)
        {
            resting_.fetch_sub(1);
            threads_.emplace_back([this, index = threads_.size()] { serve(index); });
        }
        else
            searching_.fetch_sub(1);
    }

    // Runs tasks until the workers are closed. The thread starts as the one that looks for a task.
    void serve(std::size_t index)
    {
        own = index;

        bool searches_now = true;

        for (;;)
        {
            Control* task = take(index);

            if (!task)
            {
                if (!searches_now)
                {
                    searching_.fetch_add(1);
                    searches_now = true;
                }

                for (int search = 0; search < searches && !task; ++search)
                    task = steal(index);
            }

            if (std::exchange(searches_now, false) && searching_.fetch_sub(1) == 1 && task)
                wake_one();

            if (task)
            {
                while (run(task))
                {
                }
            }
            else if (wait())
                searches_now = true;
            else
                return;
        }
    }

    Control* take(std::size_t index)
    {
        auto& queue = queues_[index];
        const std::lock_guard lock{queue.mutex};

        if (queue.tasks.empty())
            return nullptr;

        Control* task = queue.tasks.front();

        queue.tasks.pop_front();

        return task;
    }

    // Takes half of the tasks of another worker and returns the first one.
    Control* steal(std::size_t index)
    {
        for (std::size_t step = 0; step < queues_.size(); ++step)
        {
            auto& queue = queues_[(index + step) % queues_.size()];
            std::vector<Control*> stolen;

            {
                const std::lock_guard lock{queue.mutex};
                const auto count = static_cast<std::ptrdiff_t>((queue.tasks.size() + 1) / 2);

                stolen.assign(queue.tasks.begin(), queue.tasks.begin() + count);
                queue.tasks.erase(queue.tasks.begin(), queue.tasks.begin() + count);
            }

            if (stolen.empty())
                continue;

            const std::lock_guard lock{queues_[index].mutex};

            queues_[index].tasks.insert(queues_[index].tasks.end(), stolen.begin() + 1, stolen.end());

            return stolen.front();
        }

        return nullptr;
    }

    // Waits until another thread wakes this one to look for a task, or returns false when there won't be any.
    bool wait()
    {
        std::unique_lock lock{mutex_};

        resting_.fetch_add(1);

        // A task that arrived before this worker counted as resting didn't wake it.
        const bool missed = std::any_of(
            queues_.begin(),
            queues_.end(),
            [](Queue& queue)
            {
                const std::lock_guard lock{queue.mutex};

                return !queue.tasks.empty();
            }
        );

        std::size_t idle = 0;

        if (missed && searching_.compare_exchange_strong(idle, 1))
        {
            resting_.fetch_sub(1);

            return true;
        }

        ++waiting_;
        available_.wait(lock, [this] { return woken_ > 0 || closed_; });
        --waiting_;

        if (woken_ == 0)
            return false;

        --woken_;

        return true;
    }

    // Gives the task a turn. True means that it can have the next one at once.
    bool run(Control* task);

    std::vector<Queue> queues_;
    std::mutex mutex_;
    std::condition_variable available_;
    std::vector<std::thread> threads_;
    std::size_t waiting_ = 0;
    std::size_t woken_ = 0;
    bool closed_ = false;
    // How many workers wait or haven't started.
    std::atomic<std::size_t> resting_;
    // How many workers run work that blocks them.
    std::atomic<std::size_t> blocked_{0};
    // How many workers look for a task. One is enough, because it wakes the next one when it finds something.
    std::atomic<std::size_t> searching_{0};
};

// Threads for work that blocks. A thread starts when work arrives and no other one waits for it.
class Helpers
{
  public:
    void push(std::function<void()> work)
    {
        std::unique_lock lock{mutex_};

        work_.push_back(std::move(work));

        if (idle_ > 0)
        {
            lock.unlock();
            available_.notify_one();
        }
        else if (threads_.size() < limit)
            threads_.emplace_back([this] { serve(); });
    }

    void close()
    {
        std::vector<std::thread> threads;

        {
            const std::lock_guard lock{mutex_};

            closed_ = true;
            threads = std::move(threads_);
        }

        available_.notify_all();

        for (auto& thread : threads)
            thread.join();
    }

  private:
    static constexpr std::size_t limit = 512;

    void serve()
    {
        std::unique_lock lock{mutex_};

        for (;;)
        {
            if (!work_.empty())
            {
                auto work = std::move(work_.front());

                work_.pop_front();
                lock.unlock();
                work();
                lock.lock();
            }
            else if (closed_)
                return;
            else
            {
                ++idle_;
                available_.wait(lock);
                --idle_;
            }
        }
    }

    std::mutex mutex_;
    std::condition_variable available_;
    std::deque<std::function<void()>> work_;
    std::vector<std::thread> threads_;
    std::size_t idle_ = 0;
    bool closed_ = false;
};

// The second worker runs tasks while the first one is blocked.
inline Workers workers{std::max<std::size_t>(std::thread::hardware_concurrency(), 2)};
inline Helpers helpers;
inline thread_local Control* running = nullptr;

inline void wake(Control* task)
{
    auto state = task->state.load(std::memory_order_acquire);

    for (;;)
    {
        if (state != Control::waiting && state != Control::running)
            return;

        const std::uint8_t next = state == Control::waiting ? Control::ready : Control::woken;

        if (task->state.compare_exchange_weak(state, next, std::memory_order_acq_rel))
            break;
    }

    if (state == Control::waiting)
        workers.push(task);
}

// Publishes the outcome of a task and continues the one who waits for it.
inline void finish(Control* task)
{
    Control* waiter = nullptr;

    task->state.store(Control::ended, std::memory_order_release);

    {
        const std::lock_guard lock{task->mutex};

        task->has_outcome = true;
        waiter = std::exchange(task->waiter, nullptr);
    }

    if (waiter)
    {
        wake(waiter);
        waiter->release();
    }

    task->release();
}

inline bool Workers::run(Control* task)
{
    task->state.store(Control::running, std::memory_order_release);

    // A cancelled task ends without a result.
    if (!task->cancelled.load(std::memory_order_acquire))
    {
        running = task;
        task->current.resume();
        running = nullptr;

        if (!task->frame.done())
        {
            std::uint8_t state = Control::running;

            if (!task->state.compare_exchange_strong(state, Control::waiting, std::memory_order_acq_rel))
            {
                task->state.store(Control::ready, std::memory_order_release);

                return !push_last(task);
            }

            return false;
        }
    }

    task->frame.destroy();
    finish(task);

    return false;
}

template <typename Value> struct Result final : Control
{
    std::optional<Value> value;
};

// The body of a task. It runs when `start` has made a task of it.
template <typename Value> class Body
{
  public:
    struct promise_type
    {
        Result<Value>* task = nullptr;

        Body get_return_object()
        {
            return Body{std::coroutine_handle<promise_type>::from_promise(*this)};
        }

        std::suspend_always initial_suspend() const noexcept
        {
            return {};
        }

        std::suspend_always final_suspend() const noexcept
        {
            return {};
        }

        void return_value(Value value)
        {
            task->value = std::move(value);
        }

        void unhandled_exception() noexcept
        {
            task->failure = std::current_exception();
        }
    };

    std::coroutine_handle<promise_type> handle;
};

// A started task. It is cancelled when nobody joins it.
template <typename Value> class Join
{
  public:
    explicit Join(Result<Value>* task) : task_(task)
    {
    }

    Join(Join&& other) noexcept : task_(std::exchange(other.task_, nullptr))
    {
    }

    Join& operator=(Join&&) = delete;

    ~Join()
    {
        if (!task_)
            return;

        if (!joined_)
        {
            task_->cancelled.store(true, std::memory_order_release);
            wake(task_);
        }

        task_->release();
    }

    bool await_ready() const
    {
        const std::lock_guard lock{task_->mutex};

        return task_->has_outcome;
    }

    bool await_suspend(std::coroutine_handle<> coroutine) const
    {
        running->current = coroutine;

        const std::lock_guard lock{task_->mutex};

        if (task_->has_outcome)
            return false;

        running->owners.fetch_add(1, std::memory_order_relaxed);
        task_->waiter = running;

        return true;
    }

    Value await_resume()
    {
        joined_ = true;

        if (task_->failure)
            std::rethrow_exception(task_->failure);

        if (!task_->value)
            throw Cancelled{};

        return std::move(*task_->value);
    }

  private:
    Result<Value>* task_;
    bool joined_ = false;
};

template <typename Value> Join<Value> start(Body<Value> body)
{
    auto* task = new Result<Value>;

    task->current = body.handle;
    task->frame = body.handle;
    body.handle.promise().task = task;
    workers.push(task);

    return Join<Value>{task};
}

// Runs work that can block a thread without keeping tasks from running.
template <typename Work> class Blocking
{
  public:
    using Value = decltype(std::declval<Work>()());

    explicit Blocking(Work work) : work_(std::move(work))
    {
    }

    bool await_ready()
    {
        if (!workers.block())
            return false;

        complete();
        workers.unblock();

        return true;
    }

    void await_suspend(std::coroutine_handle<> coroutine)
    {
        Control* task = running;

        task->current = coroutine;
        task->owners.fetch_add(1, std::memory_order_relaxed);

        helpers.push(
            [this, task]
            {
                complete();
                wake(task);
                task->release();
            }
        );
    }

    Value await_resume()
    {
        if (failure_)
            std::rethrow_exception(failure_);

        return std::move(*value_);
    }

  private:
    void complete() noexcept
    {
        try
        {
            value_ = work_();
        }
        catch (...)
        {
            failure_ = std::current_exception();
        }
    }

    Work work_;
    std::optional<Value> value_;
    std::exception_ptr failure_;
};

struct Yield
{
    bool await_ready() const noexcept
    {
        return false;
    }

    void await_suspend(std::coroutine_handle<> coroutine) const
    {
        running->current = coroutine;
        wake(running);
    }

    void await_resume() const noexcept
    {
    }
};

// Runs a body as a task until it ends, and ends all threads then.
template <typename Value> Value run(Body<Value> body)
{
    std::mutex mutex;
    std::condition_variable ended;
    std::optional<Value> value;
    std::exception_ptr failure;
    bool done = false;

    const auto outer = [&]() -> Body<bool>
    {
        try
        {
            value = co_await start(std::move(body));
        }
        catch (...)
        {
            failure = std::current_exception();
        }

        {
            const std::lock_guard lock{mutex};

            done = true;
            ended.notify_one();
        }

        co_return true;
    };

    {
        const auto root = start(outer());
        std::unique_lock lock{mutex};

        ended.wait(lock, [&] { return done; });
    }

    workers.close();
    helpers.close();

    if (failure)
        std::rethrow_exception(failure);

    return std::move(*value);
}

}

namespace
{

#if BRAY_WORKLOAD == 10 || BRAY_WORKLOAD == 14
tasks::Body<bool> write_output(std::size_t count)
{
    for (std::size_t index = 0; index < count; ++index)
        if (!co_await tasks::Blocking{write_standard_output})
            co_return false;

    co_return true;
}
#endif

#if BRAY_WORKLOAD == 10
tasks::Body<bool> write_outputs()
{
    co_return co_await tasks::start(write_output(128));
}

bool workload()
{
    return tasks::run(write_outputs());
}
#elif BRAY_WORKLOAD == 14
tasks::Body<bool> write_outputs()
{
    auto first = tasks::start(write_output(64));
    auto second = tasks::start(write_output(64));
    const bool written = co_await first;

    co_return co_await second&& written;
}

bool workload()
{
    return tasks::run(write_outputs());
}
#elif BRAY_WORKLOAD == 32
tasks::Body<std::size_t> take_turns(std::size_t count)
{
    std::size_t turns = 0;

    while (turns < count)
    {
        co_await tasks::Yield{};
        ++turns;
    }

    co_return turns;
}

tasks::Body<std::size_t> count_turns()
{
    auto first = tasks::start(take_turns(8192));
    auto second = tasks::start(take_turns(8192));
    const std::size_t turns = co_await first;

    co_return turns + co_await second;
}

bool workload()
{
    return tasks::run(count_turns()) == 16384;
}
#else
tasks::Body<std::uint64_t> next_value(std::uint64_t value)
{
    const std::uint64_t first = value ^ (value << 13);
    const std::uint64_t second = first ^ (first >> 7);

    co_return second ^ (second << 17);
}

tasks::Body<std::uint64_t> compute()
{
    std::uint64_t value = 88172645463325252;

    for (std::size_t index = 0; index < 1024; ++index)
        value = co_await tasks::start(next_value(value));

    co_return value;
}

bool workload()
{
    return tasks::run(compute()) == 4723409133481682248U;
}
#endif

}
#endif
