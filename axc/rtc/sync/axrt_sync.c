/* axrt_sync.c -- axlang 运行时模块 */
#include "axrt.h"
#include "axrt_internal.h"


#ifdef _WIN32
struct ax_thread {
    HANDLE h;
};

static DWORD WINAPI ax_thread_proc(LPVOID arg) {
    ax_stack_thread_enter();  /* P2-2：子线程栈基准重置（_Thread_local） */
    void (**func)(void*) = (void (**)(void*))arg;
    void* user_arg = ((void**)arg)[1];
    (*func)(user_arg);
    ax_free(arg);
    return 0;
}

ax_thread* ax_thread_create(void (*func)(void*), void* arg) {
    ax_thread* t = (ax_thread*)ax_alloc((int64_t)sizeof(ax_thread));
    void** pack = (void**)ax_alloc(2 * sizeof(void*));
    pack[0] = (void*)func;
    pack[1] = arg;
    t->h = CreateThread(NULL, 0, ax_thread_proc, pack, 0, NULL);
    if (t->h == NULL) ax_oom();
    return t;
}

void ax_thread_join(ax_thread* t) {
    if (!t) return;
    WaitForSingleObject(t->h, INFINITE);
    CloseHandle(t->h);
    ax_free(t);
}

void ax_thread_join_ref(ax_thread** t) {
    if (t && *t) {
        WaitForSingleObject((*t)->h, INFINITE);
        CloseHandle((*t)->h);
        ax_free(*t);
        *t = NULL;
    }
}
#else
struct ax_thread {
    pthread_t t;
};

static void* ax_thread_proc(void* arg) {
    ax_stack_thread_enter();  /* P2-2：子线程栈基准重置（_Thread_local） */
    void (**func)(void*) = (void (**)(void*))arg;
    void* user_arg = ((void**)arg)[1];
    (*func)(user_arg);
    ax_free(arg);
    return NULL;
}

ax_thread* ax_thread_create(void (*func)(void*), void* arg) {
    ax_thread* t = (ax_thread*)ax_alloc((int64_t)sizeof(ax_thread));
    void** pack = (void**)ax_alloc(2 * sizeof(void*));
    pack[0] = (void*)func;
    pack[1] = arg;
    if (pthread_create(&t->t, NULL, ax_thread_proc, pack) != 0) ax_oom();
    return t;
}


void ax_thread_join(ax_thread* t) {
    if (!t) return;
    pthread_join(t->t, NULL);
    ax_free(t);
}

void ax_thread_join_ref(ax_thread** t) {
    if (t && *t) {
        pthread_join((*t)->t, NULL);
        ax_free(*t);
        *t = NULL;
    }
}
#endif

/* ================================================================ 阻塞队列 */
#define AX_QUEUE_CAP 256

struct ax_queue {
    void*    items[AX_QUEUE_CAP];  /* 元素副本指针 */
    int64_t  head, tail, count;
    int64_t  elem_size;
    int      closed;
#ifdef _WIN32
    CRITICAL_SECTION lock;
    CONDITION_VARIABLE not_empty;
    CONDITION_VARIABLE not_full;
#else
    pthread_mutex_t lock;
    pthread_cond_t  not_empty;
    pthread_cond_t  not_full;
#endif
};

ax_queue* ax_queue_create(int64_t elem_size) {
    ax_queue* q = (ax_queue*)ax_alloc((int64_t)sizeof(ax_queue));
    q->head = 0;
    q->tail = 0;
    q->count = 0;
    q->elem_size = elem_size;
    q->closed = 0;
#ifdef _WIN32
    InitializeCriticalSection(&q->lock);
    InitializeConditionVariable(&q->not_empty);
    InitializeConditionVariable(&q->not_full);
#else
    pthread_mutex_init(&q->lock, NULL);
    pthread_cond_init(&q->not_empty, NULL);
    pthread_cond_init(&q->not_full, NULL);
#endif
    return q;
}


void ax_queue_push(ax_queue* q, const void* data) {
    if (!q) return;
#ifdef _WIN32
    EnterCriticalSection(&q->lock);
    while (q->count >= AX_QUEUE_CAP && !q->closed) {
        SleepConditionVariableCS(&q->not_full, &q->lock, INFINITE);
    }
    if (q->closed) {
        LeaveCriticalSection(&q->lock);
        return;
    }
    void* copy = ax_alloc(q->elem_size);
    memcpy(copy, data, (size_t)q->elem_size);
    q->items[q->tail] = copy;
    q->tail = (q->tail + 1) % AX_QUEUE_CAP;
    q->count++;
    WakeConditionVariable(&q->not_empty);
    LeaveCriticalSection(&q->lock);
#else
    pthread_mutex_lock(&q->lock);
    while (q->count >= AX_QUEUE_CAP && !q->closed) {
        pthread_cond_wait(&q->not_full, &q->lock);
    }
    if (q->closed) {
        pthread_mutex_unlock(&q->lock);
        return;
    }
    void* copy = ax_alloc(q->elem_size);
    memcpy(copy, data, (size_t)q->elem_size);
    q->items[q->tail] = copy;
    q->tail = (q->tail + 1) % AX_QUEUE_CAP;
    q->count++;
    pthread_cond_signal(&q->not_empty);
    pthread_mutex_unlock(&q->lock);
#endif
}


int ax_queue_pop(ax_queue* q, void* out) {
    if (!q) return 1;
#ifdef _WIN32
    EnterCriticalSection(&q->lock);
    while (q->count == 0 && !q->closed) {
        SleepConditionVariableCS(&q->not_empty, &q->lock, INFINITE);
    }
    if (q->count == 0) {
        /* 已关闭且为空 */
        LeaveCriticalSection(&q->lock);
        return 1;
    }
    memcpy(out, q->items[q->head], (size_t)q->elem_size);
    ax_free(q->items[q->head]);
    q->items[q->head] = NULL;
    q->head = (q->head + 1) % AX_QUEUE_CAP;
    q->count--;
    WakeConditionVariable(&q->not_full);
    LeaveCriticalSection(&q->lock);
    return 0;
#else
    pthread_mutex_lock(&q->lock);
    while (q->count == 0 && !q->closed) {
        pthread_cond_wait(&q->not_empty, &q->lock);
    }
    if (q->count == 0) {
        pthread_mutex_unlock(&q->lock);
        return 1;
    }
    memcpy(out, q->items[q->head], (size_t)q->elem_size);
    ax_free(q->items[q->head]);
    q->items[q->head] = NULL;
    q->head = (q->head + 1) % AX_QUEUE_CAP;
    q->count--;
    pthread_cond_signal(&q->not_full);
    pthread_mutex_unlock(&q->lock);
    return 0;
#endif
}

/* 非阻塞弹出：队列有数据返回 0 并写出，队列为空（无论是否已关闭）立即返回 1，不阻塞。 */

/* 非阻塞弹出：队列有数据返回 0 并写出，队列为空（无论是否已关闭）立即返回 1，不阻塞。 */
int ax_queue_try_pop(ax_queue* q, void* out) {
    if (!q) return 1;
#ifdef _WIN32
    EnterCriticalSection(&q->lock);
    if (q->count == 0) {
        LeaveCriticalSection(&q->lock);
        return 1;
    }
    memcpy(out, q->items[q->head], (size_t)q->elem_size);
    ax_free(q->items[q->head]);
    q->items[q->head] = NULL;
    q->head = (q->head + 1) % AX_QUEUE_CAP;
    q->count--;
    WakeConditionVariable(&q->not_full);
    LeaveCriticalSection(&q->lock);
    return 0;
#else
    pthread_mutex_lock(&q->lock);
    if (q->count == 0) {
        pthread_mutex_unlock(&q->lock);
        return 1;
    }
    memcpy(out, q->items[q->head], (size_t)q->elem_size);
    ax_free(q->items[q->head]);
    q->items[q->head] = NULL;
    q->head = (q->head + 1) % AX_QUEUE_CAP;
    q->count--;
    pthread_cond_signal(&q->not_full);
    pthread_mutex_unlock(&q->lock);
    return 0;
#endif
}


void ax_queue_close(ax_queue* q) {
    if (!q) return;
#ifdef _WIN32
    EnterCriticalSection(&q->lock);
    q->closed = 1;
    /* 释放尚未弹出的元素副本，避免随队列结构体一并泄漏 */
    while (q->count > 0) {
        ax_free(q->items[q->head]);
        q->items[q->head] = NULL;
        q->head = (q->head + 1) % AX_QUEUE_CAP;
        q->count--;
    }
    WakeAllConditionVariable(&q->not_empty);
    WakeAllConditionVariable(&q->not_full);
    LeaveCriticalSection(&q->lock);
    DeleteCriticalSection(&q->lock);
#else
    pthread_mutex_lock(&q->lock);
    q->closed = 1;
    while (q->count > 0) {
        ax_free(q->items[q->head]);
        q->items[q->head] = NULL;
        q->head = (q->head + 1) % AX_QUEUE_CAP;
        q->count--;
    }
    pthread_cond_broadcast(&q->not_empty);
    pthread_cond_broadcast(&q->not_full);
    pthread_mutex_unlock(&q->lock);
    pthread_mutex_destroy(&q->lock);
    pthread_cond_destroy(&q->not_empty);
    pthread_cond_destroy(&q->not_full);
#endif
    ax_free(q);
}

void ax_queue_close_ref(ax_queue** q) {
    if (q && *q) {
        ax_queue_close(*q);
        *q = NULL;
    }
}

/* ================================================================ sync 模块（对标 Go sync，P2） */

/* --- 互斥锁 --- */

/* ================================================================ sync 模块（对标 Go sync，P2） */

/* --- 同步原语懒初始化全局守护（线程安全，对标 ax_channel_lazy_init） --- */
#ifdef _WIN32
static INIT_ONCE g_sync_init_once = INIT_ONCE_STATIC_INIT;
static CRITICAL_SECTION g_sync_init_cs;
static BOOL CALLBACK sync_init_once_proc(PINIT_ONCE once, PVOID param, PVOID* ctx) {
    (void)once; (void)param; (void)ctx;
    InitializeCriticalSection(&g_sync_init_cs);
    return TRUE;
}
#else
static pthread_once_t g_sync_init_once = PTHREAD_ONCE_INIT;
static pthread_mutex_t g_sync_init_mu;
static void sync_init_once_proc(void) {
    pthread_mutex_init(&g_sync_init_mu, NULL);
}
#endif

static void ax_sync_lazy_init_enter(void) {
#ifdef _WIN32
    PVOID ctx = NULL;
    InitOnceExecuteOnce(&g_sync_init_once, sync_init_once_proc, NULL, &ctx);
    EnterCriticalSection(&g_sync_init_cs);
#else
    pthread_once(&g_sync_init_once, sync_init_once_proc);
    pthread_mutex_lock(&g_sync_init_mu);
#endif
}

static void ax_sync_lazy_init_leave(void) {
#ifdef _WIN32
    LeaveCriticalSection(&g_sync_init_cs);
#else
    pthread_mutex_unlock(&g_sync_init_mu);
#endif
}

/* --- 互斥锁 --- */
void ax_mutex_lock(ax_mutex* m) {
    if (!m) return;
    if (!m->initialized) {
        ax_sync_lazy_init_enter();
        if (!m->initialized) {
#ifdef _WIN32
            InitializeCriticalSection(&m->cs);
#else
            pthread_mutex_init(&m->mu, NULL);
#endif
            m->initialized = 1;
        }
        ax_sync_lazy_init_leave();
    }
#ifdef _WIN32
    EnterCriticalSection(&m->cs);
#else
    pthread_mutex_lock(&m->mu);
#endif
}


void ax_mutex_unlock(ax_mutex* m) {
    if (!m) return;
    if (!m->initialized) {
        return;  /* 未曾加锁，无需解锁 */
    }
#ifdef _WIN32
    LeaveCriticalSection(&m->cs);
#else
    pthread_mutex_unlock(&m->mu);
#endif
}

/* --- 读写锁 --- */

/* --- 读写锁 --- */
void ax_rwmutex_lock(ax_rwmutex* rw) {
    if (!rw) return;
    if (!rw->initialized) {
        ax_sync_lazy_init_enter();
        if (!rw->initialized) {
#ifndef _WIN32
            pthread_rwlock_init(&rw->rw, NULL);
#endif
            rw->initialized = 1;
        }
        ax_sync_lazy_init_leave();
    }
#ifdef _WIN32
    AcquireSRWLockExclusive(&rw->srw);
#else
    pthread_rwlock_wrlock(&rw->rw);
#endif
}


void ax_rwmutex_unlock(ax_rwmutex* rw) {
    if (!rw) return;
    if (!rw->initialized) {
        return;
    }
#ifdef _WIN32
    ReleaseSRWLockExclusive(&rw->srw);
#else
    pthread_rwlock_unlock(&rw->rw);
#endif
}


void ax_rwmutex_rlock(ax_rwmutex* rw) {
    if (!rw) return;
    if (!rw->initialized) {
        ax_sync_lazy_init_enter();
        if (!rw->initialized) {
#ifndef _WIN32
            pthread_rwlock_init(&rw->rw, NULL);
#endif
            rw->initialized = 1;
        }
        ax_sync_lazy_init_leave();
    }
#ifdef _WIN32
    AcquireSRWLockShared(&rw->srw);
#else
    pthread_rwlock_rdlock(&rw->rw);
#endif
}


void ax_rwmutex_runlock(ax_rwmutex* rw) {
    if (!rw) return;
    if (!rw->initialized) {
        return;
    }
#ifdef _WIN32
    ReleaseSRWLockShared(&rw->srw);
#else
    pthread_rwlock_unlock(&rw->rw);
#endif
}

/* --- 等待组 --- */

/* --- 等待组 --- */
void ax_waitgroup_add(ax_waitgroup* wg, int64_t delta) {
    if (!wg) return;
    if (!wg->initialized) {
        ax_sync_lazy_init_enter();
        if (!wg->initialized) {
#ifdef _WIN32
            InitializeCriticalSection(&wg->cs);
            InitializeConditionVariable(&wg->cv);
#else
            pthread_mutex_init(&wg->mu, NULL);
            pthread_cond_init(&wg->cv, NULL);
#endif
            wg->initialized = 1;
        }
        ax_sync_lazy_init_leave();
    }
#ifdef _WIN32
    EnterCriticalSection(&wg->cs);
#else
    pthread_mutex_lock(&wg->mu);
#endif
    wg->counter += delta;
    if (wg->counter <= 0) {
#ifdef _WIN32
        WakeAllConditionVariable(&wg->cv);
#else
        pthread_cond_broadcast(&wg->cv);
#endif
    }
#ifdef _WIN32
    LeaveCriticalSection(&wg->cs);
#else
    pthread_mutex_unlock(&wg->mu);
#endif
}


void ax_waitgroup_done(ax_waitgroup* wg) {
    ax_waitgroup_add(wg, -1);
}


void ax_waitgroup_wait(ax_waitgroup* wg) {
    if (!wg) return;
    if (!wg->initialized) {
        return;  /* 未 Add 过，计数器为 0，无需等待 */
    }
#ifdef _WIN32
    EnterCriticalSection(&wg->cs);
    while (wg->counter > 0) {
        SleepConditionVariableCS(&wg->cv, &wg->cs, INFINITE);
    }
    LeaveCriticalSection(&wg->cs);
#else
    pthread_mutex_lock(&wg->mu);
    while (wg->counter > 0) {
        pthread_cond_wait(&wg->cv, &wg->mu);
    }
    pthread_mutex_unlock(&wg->mu);
#endif
}

/* --- Once --- */
/* axlang 尚无闭包/函数值，Once.Do 无可传回调；C 层仅提供 done 标志快路径，
 * 上层在串行化上下文中调用。 */

/* --- Once --- */
/* axlang 尚无闭包/函数值，Once.Do 无可传回调；C 层仅提供 done 标志快路径，
 * 上层在串行化上下文中调用。 */
void ax_once_do(ax_once* o) {
    if (!o) return;
    if (o->done) return;
#ifdef _WIN32
    /* INIT_ONCE 需静态初始化，对堆分配结构体不直接适用；此处以 done 标志
     * 作快路径，并由调用方保证串行化（axlang 单线程或用户自行加锁）。 */
    o->done = 1;
#else
    pthread_once(&o->once, NULL);
    o->done = 1;
#endif
}

/* --- 信号量（P1-3） --- */
void ax_semaphore_init(ax_semaphore* s, int64_t initial_count) {
    if (!s || s->initialized) return;
    if (initial_count < 0) initial_count = 0;
#ifdef _WIN32
    {
        /* CreateSemaphoreW 初值与上限均为 LONG 范围内的非负值 */
        long initial = initial_count > (int64_t)0x7FFFFFFF
            ? 0x7FFFFFFFL : (long)initial_count;
        s->sem = CreateSemaphoreW(NULL, initial, 0x7FFFFFFFL, NULL);
        if (s->sem == NULL) ax_oom();
    }
#else
    {
        unsigned initial = initial_count > (int64_t)0x7FFFFFFF
            ? 0x7FFFFFFFu : (unsigned)initial_count;
        if (sem_init(&s->sem, 0, initial) != 0) ax_oom();
    }
#endif
    s->initial_count = initial_count;
    s->initialized = 1;
}

/* 懒初始化：未显式 Init 即操作时，以 initial_count（默认 0）初始化 */
static void ax_semaphore_lazy_init(ax_semaphore* s) {
    if (!s->initialized) {
        ax_semaphore_init(s, s->initial_count);
    }
}

void ax_semaphore_acquire(ax_semaphore* s) {
    if (!s) return;
    ax_semaphore_lazy_init(s);
#ifdef _WIN32
    WaitForSingleObject(s->sem, INFINITE);
#else
    sem_wait(&s->sem);
#endif
}

int ax_semaphore_try_acquire(ax_semaphore* s) {
    if (!s) return 0;
    ax_semaphore_lazy_init(s);
#ifdef _WIN32
    return WaitForSingleObject(s->sem, 0) == WAIT_OBJECT_0 ? 1 : 0;
#else
    return sem_trywait(&s->sem) == 0 ? 1 : 0;
#endif
}

void ax_semaphore_release(ax_semaphore* s) {
    if (!s || !s->initialized) return;
#ifdef _WIN32
    ReleaseSemaphore(s->sem, 1, NULL);
#else
    sem_post(&s->sem);
#endif
}

/* ================================================================ 通道（P2-1，对标 Go chan） */

/* 实际缓冲槽数：cap>0 用 cap，cap=0 用 1（rendezvous 单槽） */
static int64_t ax_channel_slots(const ax_channel* ch) {
    return ch->cap > 0 ? ch->cap : 1;
}

static void ax_channel_platform_init(ax_channel* ch) {
#ifdef _WIN32
    InitializeCriticalSection(&ch->cs);
    InitializeConditionVariable(&ch->cv_not_full);
    InitializeConditionVariable(&ch->cv_not_empty);
#else
    pthread_mutex_init(&ch->mu, NULL);
    pthread_cond_init(&ch->cv_not_full, NULL);
    pthread_cond_init(&ch->cv_not_empty, NULL);
#endif
}

static void ax_channel_platform_lock(ax_channel* ch) {
#ifdef _WIN32
    EnterCriticalSection(&ch->cs);
#else
    pthread_mutex_lock(&ch->mu);
#endif
}

static void ax_channel_platform_unlock(ax_channel* ch) {
#ifdef _WIN32
    LeaveCriticalSection(&ch->cs);
#else
    pthread_mutex_unlock(&ch->mu);
#endif
}

static void ax_channel_signal_not_full(ax_channel* ch) {
#ifdef _WIN32
    WakeAllConditionVariable(&ch->cv_not_full);
#else
    pthread_cond_broadcast(&ch->cv_not_full);
#endif
}

static void ax_channel_signal_not_empty(ax_channel* ch) {
#ifdef _WIN32
    WakeAllConditionVariable(&ch->cv_not_empty);
#else
    pthread_cond_broadcast(&ch->cv_not_empty);
#endif
}

/* 等待条件变量（平台差异封装）：调用方用 ch->count/closed 写 while 循环判断 */
static void ax_channel_wait_not_full(ax_channel* ch) {
#ifdef _WIN32
    SleepConditionVariableCS(&ch->cv_not_full, &ch->cs, INFINITE);
#else
    pthread_cond_wait(&ch->cv_not_full, &ch->mu);
#endif
}

static void ax_channel_wait_not_empty(ax_channel* ch) {
#ifdef _WIN32
    SleepConditionVariableCS(&ch->cv_not_empty, &ch->cs, INFINITE);
#else
    pthread_cond_wait(&ch->cv_not_empty, &ch->mu);
#endif
}

void ax_channel_init(ax_channel* ch, int64_t cap) {
    if (!ch || ch->initialized) return;
    if (cap < 0) cap = 0;
    ax_channel_platform_init(ch);
    ch->buf = (int64_t*)ax_alloc((cap > 0 ? cap : 1) * (int64_t)sizeof(int64_t));
    ch->cap = cap;
    ch->head = 0;
    ch->count = 0;
    ch->closed = 0;
    ch->initialized = 1;
}

/* 释放通道缓冲与平台原语：仅限无并发使用方时调用（进程收尾/测试清理）。
   幂等：未初始化或已销毁（buf 置 NULL）直接返回。 */
void ax_channel_destroy(ax_channel* ch) {
    if (!ch || !ch->initialized || !ch->buf) return;
    ax_free(ch->buf);
    ch->buf = NULL;
    ch->cap = 0;
    ch->head = 0;
    ch->count = 0;
    ch->closed = 0;
    ch->initialized = 0;
#ifdef _WIN32
    DeleteCriticalSection(&ch->cs);
#else
    pthread_mutex_destroy(&ch->mu);
    pthread_cond_destroy(&ch->cv_not_full);
    pthread_cond_destroy(&ch->cv_not_empty);
#endif
}

/* ================================================================ 阻塞队列 */
/* 通道懒初始化全局守护：防止多个线程并发对同一未初始化通道调用
 * ax_channel_init，导致 InitializeCriticalSection / pthread_mutex_init
 * 被重复执行（未加锁的检查-then-初始化竞争）。使用一次性初始化
 * 原语保护一个进程范围的初始化互斥量，再以该互斥量保护各通道的
 * 懒初始化（只在首次使用时发生，开销可忽略）。 */
#ifdef _WIN32
static INIT_ONCE g_ch_init_once = INIT_ONCE_STATIC_INIT;
static CRITICAL_SECTION g_ch_init_cs;
static BOOL CALLBACK ch_init_once_proc(PINIT_ONCE once, PVOID param, PVOID* ctx) {
    (void)once; (void)param; (void)ctx;
    InitializeCriticalSection(&g_ch_init_cs);
    return TRUE;
}
#else
static pthread_once_t g_ch_init_once = PTHREAD_ONCE_INIT;
static pthread_mutex_t g_ch_init_mu;
static void ch_init_once_proc(void) {
    pthread_mutex_init(&g_ch_init_mu, NULL);
}
#endif

/* 懒初始化：未显式 Init 即操作时，按容量 0（无缓冲）初始化 */
static void ax_channel_lazy_init(ax_channel* ch) {
    if (!ch->initialized) {
#ifdef _WIN32
        PVOID ctx = NULL;
        InitOnceExecuteOnce(&g_ch_init_once, ch_init_once_proc, NULL, &ctx);
        EnterCriticalSection(&g_ch_init_cs);
#else
        pthread_once(&g_ch_init_once, ch_init_once_proc);
        pthread_mutex_lock(&g_ch_init_mu);
#endif
        if (!ch->initialized) {
            ax_channel_init(ch, 0);
        }
#ifdef _WIN32
        LeaveCriticalSection(&g_ch_init_cs);
#else
        pthread_mutex_unlock(&g_ch_init_mu);
#endif
    }
}

int ax_channel_send(ax_channel* ch, int64_t v) {
    if (!ch) return 0;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    while ((int64_t)ch->count >= ax_channel_slots(ch) && !ch->closed) {
        ax_channel_wait_not_full(ch);
    }
    if (ch->closed) {
        ax_channel_platform_unlock(ch);
        return 0;
    }
    ch->buf[(ch->head + ch->count) % ax_channel_slots(ch)] = v;
    ch->count++;
    ax_channel_signal_not_empty(ch);
    /* 无缓冲（rendezvous）：值已交付，阻塞到接收方取走 */
    while (ch->count > 0 && ch->cap == 0 && !ch->closed) {
        ax_channel_wait_not_full(ch);
    }
    ax_channel_platform_unlock(ch);
    return 1;
}

int ax_channel_try_send(ax_channel* ch, int64_t v) {
    if (!ch) return 0;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    if (ch->closed || (int64_t)ch->count >= ax_channel_slots(ch)) {
        ax_channel_platform_unlock(ch);
        return 0;
    }
    ch->buf[(ch->head + ch->count) % ax_channel_slots(ch)] = v;
    ch->count++;
    ax_channel_signal_not_empty(ch);
    ax_channel_platform_unlock(ch);
    return 1;
}

int64_t ax_channel_receive(ax_channel* ch) {
    if (!ch) return 0;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    while (ch->count == 0 && !ch->closed) {
        ax_channel_wait_not_empty(ch);
    }
    if (ch->count == 0) {
        /* 已关闭且为空：返回零值 0，关闭状态由 ax_channel_closed 查询 */
        ax_channel_platform_unlock(ch);
        return 0;
    }
    int64_t v = ch->buf[ch->head % ax_channel_slots(ch)];
    ch->head = (ch->head + 1) % ax_channel_slots(ch);
    ch->count--;
    ax_channel_signal_not_full(ch);
    ax_channel_platform_unlock(ch);
    return v;
}

int ax_channel_try_receive(ax_channel* ch, int64_t* out) {
    if (!ch) return 0;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    if (ch->count == 0) {
        ax_channel_platform_unlock(ch);
        return 0;
    }
    *out = ch->buf[ch->head % ax_channel_slots(ch)];
    ch->head = (ch->head + 1) % ax_channel_slots(ch);
    ch->count--;
    ax_channel_signal_not_full(ch);
    ax_channel_platform_unlock(ch);
    return 1;
}

void ax_channel_close(ax_channel* ch) {
    if (!ch) return;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    ch->closed = 1;
    ax_channel_signal_not_empty(ch);
    ax_channel_signal_not_full(ch);
    ax_channel_platform_unlock(ch);
}

int ax_channel_closed(ax_channel* ch) {
    if (!ch) return 1;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    int c = ch->closed;
    ax_channel_platform_unlock(ch);
    return c;
}

int64_t ax_channel_len(ax_channel* ch) {
    if (!ch) return 0;
    ax_channel_lazy_init(ch);
    ax_channel_platform_lock(ch);
    int64_t n = ch->count;
    ax_channel_platform_unlock(ch);
    return n;
}

int64_t ax_channel_cap(ax_channel* ch) {
    if (!ch) return 0;
    ax_channel_lazy_init(ch);
    return ch->cap;
}

/* 通道多路复用（对标 Go select）：
 * 非阻塞探测所有分支的就绪状态（发送：未关闭且未满；接收：非空或已关闭）。
 * 就绪则随机选一个并执行收发，返回其下标；无就绪且 blocking 则按 1 ms 间隔
 * 轮询直至有分支就绪；无就绪且 !blocking 返回 -1。
 * 多个就绪时随机选一；竞态导致选中分支在加锁后已不就绪时重新探测，避免
 * 丢失唤醒或误报。仅持单一通道锁，不涉及多锁嵌套，因而无死锁。
 */
int ax_channel_select(ax_channel_sel* sels, int n, int blocking) {
    if (!sels || n <= 0) return -1;
    int* ready = (int*)ax_alloc((int64_t)n * sizeof(int));
    if (!ready) ax_oom();
    for (;;) {
        int ready_count = 0;
        /* 探测 pass：非消费式判断就绪，不持有跨通道锁 */
        for (int i = 0; i < n; i++) {
            ax_channel* ch = sels[i].ch;
            if (!ch) continue;
            ax_channel_lazy_init(ch);
            ax_channel_platform_lock(ch);
            int r;
            if (sels[i].is_send) {
                r = !ch->closed && (int64_t)ch->count < ax_channel_slots(ch);
            } else {
                r = ch->count > 0 || ch->closed;
            }
            ax_channel_platform_unlock(ch);
            if (r) ready[ready_count++] = i;
        }
        if (ready_count > 0) {
            int target = ax_rand_int(ready_count); /* [0, ready_count) */
            int chosen = ready[target];
            ax_channel* ch = sels[chosen].ch;
            ax_channel_platform_lock(ch);
            int ok = 0;
            if (sels[chosen].is_send) {
                /* 发送：再探测后放入槽位；无缓冲需阻塞到接收方取走 */
                if (!ch->closed && (int64_t)ch->count < ax_channel_slots(ch)) {
                    ch->buf[(ch->head + ch->count) % ax_channel_slots(ch)] = sels[chosen].val;
                    ch->count++;
                    ax_channel_signal_not_empty(ch);
                    while (ch->count > 0 && ch->cap == 0 && !ch->closed) {
                        ax_channel_wait_not_full(ch);
                    }
                    ok = 1;
                }
            } else {
                /* 接收：有值取出；已关闭且为空返回 0 */
                if (ch->count > 0) {
                    *sels[chosen].out = ch->buf[ch->head % ax_channel_slots(ch)];
                    ch->head = (ch->head + 1) % ax_channel_slots(ch);
                    ch->count--;
                    ax_channel_signal_not_full(ch);
                    ok = 1;
                } else if (ch->closed) {
                    *sels[chosen].out = 0;
                    ok = 1;
                }
            }
            ax_channel_platform_unlock(ch);
            ax_free(ready);
            if (ok) return chosen;
            /* 竞态：被选中分支在加锁后已不就绪，重新探测 */
            continue;
        }
        if (!blocking) {
            ax_free(ready);
            return -1;
        }
        /* 阻塞：轮询，避免独占单一条件变量而漏掉其他通道的就绪 */
        ax_time_sleep(1);
    }
}

/* ================================================================ 栈溢出检测（P2-2） */

/* 本线程栈基准（main 或线程入口附近的栈地址，近似栈顶高地址）。
 * C11 _Thread_local：子线程由 ax_thread_proc trampoline 调 ax_stack_thread_enter 重置。 */
static _Thread_local char* ax_stack_base = NULL;
static _Thread_local int64_t ax_stack_limit = 0;
static int64_t ax_stack_default_limit = (int64_t)1 << 20; /* 1 MiB */

/* 线程入口调用：基准未设置，使该线程的检测进入"未启用"状态，
 * 直到用户线程函数自身的 main/init 调用 ax_stack_check_init。
 * 这里显式置 NULL 以防线程复用 TLS 残留（Windows 线程 TLS 每线程独立，置 NULL 仅为对称）。 */
void ax_stack_thread_enter(void) {
    ax_stack_base = NULL;
    ax_stack_limit = 0;
}

void ax_stack_check_init(volatile void* anchor, int64_t limit_bytes) {
    ax_stack_base = (char*)(uintptr_t)anchor;
    ax_stack_limit = limit_bytes > 0 ? limit_bytes : ax_stack_default_limit;
}

int ax_stack_exceeded(volatile void* anchor) {
    if (!ax_stack_base) return 0;  /* 检测未启用（shared 库、未插桩入口等） */
    /* 栈通常向低地址生长：used = base - anchor。向上生长的平台取绝对值。 */
    int64_t used = (int64_t)(ax_stack_base - (char*)(uintptr_t)anchor);
    if (used < 0) used = -used;
    return used > ax_stack_limit;
}

void ax_stack_check_point(volatile void* anchor, int64_t limit_bytes) {
    if (!ax_stack_base) {
        /* 本线程首个插桩函数：记录栈基准（main 线程=main 附近；子线程经
         * ax_thread_proc 重置后=线程函数附近），本函数自身不检查。 */
        ax_stack_check_init(anchor, limit_bytes);
        return;
    }
    if (ax_stack_exceeded(anchor)) {
        ax_trap(R_STACK_OVERFLOW, "<ax>", 0, 0, "stack overflow");
    }
}

/* ================================================================ ax_std_* 标准库包装层 */

/* ax_std_* sync 模块 C 接口，封装 axrt 同步原语。
 * 参数为 void* 以兼容 ax_stdlib.h 声明，内部转回对应句柄类型。 */
void ax_std_mutex_lock(void* m) {
    ax_mutex_lock((ax_mutex*)m);
}

void ax_std_mutex_unlock(void* m) {
    ax_mutex_unlock((ax_mutex*)m);
}

void ax_std_rwmutex_lock(void* rw) {
    ax_rwmutex_lock((ax_rwmutex*)rw);
}

void ax_std_rwmutex_unlock(void* rw) {
    ax_rwmutex_unlock((ax_rwmutex*)rw);
}

void ax_std_rwmutex_rlock(void* rw) {
    ax_rwmutex_rlock((ax_rwmutex*)rw);
}

void ax_std_rwmutex_runlock(void* rw) {
    ax_rwmutex_runlock((ax_rwmutex*)rw);
}

void ax_std_waitgroup_add(void* wg, int64_t delta) {
    ax_waitgroup_add((ax_waitgroup*)wg, delta);
}

void ax_std_waitgroup_done(void* wg) {
    ax_waitgroup_done((ax_waitgroup*)wg);
}

void ax_std_waitgroup_wait(void* wg) {
    ax_waitgroup_wait((ax_waitgroup*)wg);
}

void ax_std_once_do(void* o) {
    ax_once_do((ax_once*)o);
}

void ax_std_semaphore_init(void* s, int64_t initial_count) {
    ax_semaphore_init((ax_semaphore*)s, initial_count);
}

void ax_std_semaphore_acquire(void* s) {
    ax_semaphore_acquire((ax_semaphore*)s);
}

int ax_std_semaphore_try_acquire(void* s) {
    return ax_semaphore_try_acquire((ax_semaphore*)s);
}

void ax_std_semaphore_release(void* s) {
    ax_semaphore_release((ax_semaphore*)s);
}

/* --- 通道（P2-1） --- */
void ax_std_channel_init(void* ch, int64_t cap) {
    ax_channel_init((ax_channel*)ch, cap);
}

int ax_std_channel_send(void* ch, int64_t v) {
    return ax_channel_send((ax_channel*)ch, v);
}

int ax_std_channel_try_send(void* ch, int64_t v) {
    return ax_channel_try_send((ax_channel*)ch, v);
}

int64_t ax_std_channel_receive(void* ch) {
    return ax_channel_receive((ax_channel*)ch);
}

int ax_std_channel_try_receive(void* ch, int64_t* out) {
    return ax_channel_try_receive((ax_channel*)ch, out);
}

void ax_std_channel_close(void* ch) {
    ax_channel_close((ax_channel*)ch);
}

int ax_std_channel_closed(void* ch) {
    return ax_channel_closed((ax_channel*)ch);
}

int64_t ax_std_channel_len(void* ch) {
    return ax_channel_len((ax_channel*)ch);
}

int64_t ax_std_channel_cap(void* ch) {
    return ax_channel_cap((ax_channel*)ch);
}
