//go:build darwin && cgo

package fsevents

/*
#cgo LDFLAGS: -framework CoreServices -framework CoreFoundation
#include <CoreServices/CoreServices.h>
#include <dispatch/dispatch.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

// One callback's events, packed: for each event its id (8 bytes), its flags
// (4), the length of its path (4), then the path (not terminated). Fields are
// copied with memcpy: nothing is aligned.
typedef struct lu_chunk {
	struct lu_chunk *next;
	size_t n;    // events
	size_t size; // bytes of data
	char data[];
} lu_chunk;

// lu_replay hands the events of one history replay over to Go while the
// history is read. The stream callback only copies them into a chunk (it
// runs on the stream's dispatch queue) and queues it; Go takes the chunks one
// by one (lu_replay_next). The queue is bounded in bytes: when Go is slower
// than fseventsd the callback waits, and fseventsd then reports the events it
// could not deliver as dropped (the replay is run again, see replay).
typedef struct {
	pthread_mutex_t mu;
	pthread_cond_t more; // a chunk was queued, or the replay ended
	pthread_cond_t room; // the consumer took a chunk, or left
	lu_chunk *head, *tail;
	size_t queued, limit; // bytes waiting, and their bound
	int done;             // HistoryDone was reached
	int failed;           // out of memory
	int stopped;          // the consumer left: what comes is dropped
	int ended;            // only touched on the stream's serial queue
	FSEventStreamRef stream;
	dispatch_queue_t queue;
} lu_replay;

static void lu_noop(void *arg) { (void)arg; }

static void lu_callback(ConstFSEventStreamRef stream, void *info, size_t n, void *paths,
                        const FSEventStreamEventFlags flags[], const FSEventStreamEventId ids[]) {
	(void)stream;
	lu_replay *r = (lu_replay *)info;
	char **ps = (char **)paths;
	if (r->ended) {
		return;
	}
	size_t count = 0, size = 0;
	int done = 0;
	for (size_t i = 0; i < n; i++) {
		if (flags[i] & kFSEventStreamEventFlagHistoryDone) {
			done = 1; // live events are not wanted
			break;
		}
		size += 16 + (ps[i] != NULL ? strlen(ps[i]) : 0);
		count++;
	}
	lu_chunk *c = NULL;
	if (count > 0) {
		c = malloc(sizeof *c + size);
	}
	if (c != NULL) {
		char *p = c->data;
		for (size_t i = 0; i < count; i++) {
			uint64_t id = (uint64_t)ids[i];
			uint32_t fl = (uint32_t)flags[i];
			uint32_t len = ps[i] != NULL ? (uint32_t)strlen(ps[i]) : 0;
			memcpy(p, &id, 8);
			memcpy(p + 8, &fl, 4);
			memcpy(p + 12, &len, 4);
			if (len > 0) {
				memcpy(p + 16, ps[i], len);
			}
			p += 16 + len;
		}
		c->next = NULL;
		c->n = count;
		c->size = size;
	}
	pthread_mutex_lock(&r->mu);
	if (count > 0 && c == NULL) {
		r->failed = 1;
	} else if (c != NULL) {
		// (a chunk bigger than the bound passes when nothing else waits)
		while (r->queued > 0 && r->queued + size > r->limit && !r->stopped) {
			pthread_cond_wait(&r->room, &r->mu);
		}
		if (r->stopped) {
			free(c);
		} else {
			if (r->tail != NULL) {
				r->tail->next = c;
			} else {
				r->head = c;
			}
			r->tail = c;
			r->queued += size;
		}
	}
	if (done && !r->failed) {
		r->done = 1;
	}
	if (done || r->failed || r->stopped) {
		r->ended = 1;
	}
	pthread_cond_signal(&r->more);
	pthread_mutex_unlock(&r->mu);
}

static lu_replay *lu_replay_new(size_t limit) {
	lu_replay *r = calloc(1, sizeof *r);
	if (r != NULL) {
		r->limit = limit;
		pthread_mutex_init(&r->mu, NULL);
		pthread_cond_init(&r->more, NULL);
		pthread_cond_init(&r->room, NULL);
	}
	return r;
}

// lu_replay_start starts replaying the history since `since` for roots.
// Returns 0, or -1 when the stream could not be created or started.
static int lu_replay_start(lu_replay *r, char **roots, int nroots, uint64_t since) {
	CFMutableArrayRef paths = CFArrayCreateMutable(NULL, nroots, &kCFTypeArrayCallBacks);
	if (paths == NULL) {
		return -1;
	}
	for (int i = 0; i < nroots; i++) {
		CFStringRef s = CFStringCreateWithFileSystemRepresentation(NULL, roots[i]);
		if (s == NULL) {
			CFRelease(paths);
			return -1;
		}
		CFArrayAppendValue(paths, s);
		CFRelease(s);
	}
	FSEventStreamContext sc;
	memset(&sc, 0, sizeof sc);
	sc.info = r;
	FSEventStreamRef stream = FSEventStreamCreate(NULL, lu_callback, &sc, paths, (FSEventStreamEventId)since, 0.0,
		kFSEventStreamCreateFlagNoDefer | kFSEventStreamCreateFlagFileEvents);
	CFRelease(paths);
	if (stream == NULL) {
		return -1;
	}
	dispatch_queue_t q = dispatch_queue_create("lu-cleaner.fsevents", DISPATCH_QUEUE_SERIAL);
	FSEventStreamSetDispatchQueue(stream, q);
	if (!FSEventStreamStart(stream)) {
		FSEventStreamInvalidate(stream);
		FSEventStreamRelease(stream);
		dispatch_release(q);
		return -1;
	}
	r->stream = stream;
	r->queue = q;
	return 0;
}

// lu_replay_next waits up to wait_ns for the next chunk and returns it (the
// caller frees it), or NULL with *state: 0 nothing yet, 1 the history was
// read to its end, 2 memory ran out.
static lu_chunk *lu_replay_next(lu_replay *r, int64_t wait_ns, int *state) {
	pthread_mutex_lock(&r->mu);
	if (r->head == NULL && !r->done && !r->failed && wait_ns > 0) {
		struct timespec ts = {wait_ns / 1000000000, wait_ns % 1000000000};
		pthread_cond_timedwait_relative_np(&r->more, &r->mu, &ts);
	}
	lu_chunk *c = r->head;
	if (c != NULL) {
		r->head = c->next;
		if (r->head == NULL) {
			r->tail = NULL;
		}
		r->queued -= c->size;
		pthread_cond_signal(&r->room);
		*state = 0;
	} else {
		*state = r->failed ? 2 : r->done ? 1 : 0;
	}
	pthread_mutex_unlock(&r->mu);
	return c;
}

static char *lu_chunk_data(lu_chunk *c) { return c->data; }

// lu_replay_free stops the stream and releases everything. No callback runs
// once it returns.
static void lu_replay_free(lu_replay *r) {
	pthread_mutex_lock(&r->mu);
	r->stopped = 1;
	pthread_cond_broadcast(&r->room); // a callback waiting for room
	pthread_mutex_unlock(&r->mu);
	if (r->stream != NULL) {
		FSEventStreamStop(r->stream);
		FSEventStreamInvalidate(r->stream);
		dispatch_sync_f(r->queue, NULL, lu_noop);
		FSEventStreamRelease(r->stream);
		dispatch_release(r->queue);
	}
	for (lu_chunk *c = r->head; c != NULL;) {
		lu_chunk *next = c->next;
		free(c);
		c = next;
	}
	pthread_cond_destroy(&r->more);
	pthread_cond_destroy(&r->room);
	pthread_mutex_destroy(&r->mu);
	free(r);
}

static uint64_t lu_current_event_id(void) {
	return (uint64_t)FSEventsGetCurrentEventId();
}

// lu_volume_uuid writes the UUID of the FSEvents database of dev into buf
// (at least 37 bytes); returns 0 on success.
static int lu_volume_uuid(dev_t dev, char *buf, size_t len) {
	CFUUIDRef u = FSEventsCopyUUIDForDevice(dev);
	if (u == NULL) {
		return -1;
	}
	CFStringRef s = CFUUIDCreateString(NULL, u);
	CFRelease(u);
	if (s == NULL) {
		return -1;
	}
	Boolean ok = CFStringGetCString(s, buf, (CFIndex)len, kCFStringEncodingUTF8);
	CFRelease(s);
	return ok ? 0 : -1;
}
*/
import "C"

import (
	"context"
	"encoding/binary"
	"fmt"
	"os"
	"time"
	"unsafe"

	"golang.org/x/sys/unix"
)

const supported = true

// queueBytes bounds the events waiting between the stream callback and Go
// (about 150 bytes per event): the memory of a replay does not grow with the
// length of the history. A variable for tests.
var queueBytes = 8 << 20

// dropRetries: replays run again when events were dropped on the way.
const dropRetries = 2

func currentEventID() uint64 { return uint64(C.lu_current_event_id()) }

func volumeUUID(path string) string {
	var st unix.Stat_t
	if err := unix.Stat(path, &st); err != nil {
		return ""
	}
	var buf [64]C.char
	if C.lu_volume_uuid(C.dev_t(st.Dev), &buf[0], C.size_t(len(buf))) != 0 {
		return ""
	}
	return C.GoString(&buf[0])
}

type outcome int

const (
	historyRead    outcome = iota // to its end
	historyStopped                // fn returned false
	historyDropped                // events were dropped on the way
	historyFailed                 // no stream, no memory, timeout, cancelled
)

func replay(ctx context.Context, roots []string, since uint64, timeout time.Duration, fn func(Event) bool) bool {
	if ctx.Err() != nil {
		return false
	}
	arr := (**C.char)(C.malloc(C.size_t(len(roots)) * C.size_t(unsafe.Sizeof((*C.char)(nil)))))
	defer C.free(unsafe.Pointer(arr))
	croots := unsafe.Slice(arr, len(roots))
	for i, p := range roots {
		croots[i] = C.CString(p)
	}
	defer func() {
		for _, p := range croots {
			C.free(unsafe.Pointer(p))
		}
	}()
	// Under a heavy load fseventsd coalesces the events it cannot deliver in
	// time into a "must rescan everything" (UserDropped): the history itself
	// is complete, so replay it again a few times before giving up. The
	// events delivered before the drop are then delivered again; on the last
	// attempt the drop itself is delivered, for the caller to handle.
	deadline := time.Now().Add(timeout)
	for attempt := 0; ; attempt++ {
		res, events, why := replayOnce(ctx, arr, len(roots), since, deadline, attempt == dropRetries, fn)
		switch res {
		case historyRead, historyStopped:
			return true
		case historyDropped:
			select {
			case <-ctx.Done():
				return false
			case <-time.After(time.Duration(50<<(2*attempt)) * time.Millisecond):
			}
		default:
			if os.Getenv("LU_TRACE") != "" {
				fmt.Fprintf(os.Stderr, "[trace] fsevents: %s; roots=%d events=%d attempt=%d\n", why, len(roots), events, attempt+1)
			}
			return false
		}
	}
}

// replayOnce runs one stream until the history is read, fn stops it, events
// were dropped (unless deliverDrops) or it fails. Events reach fn while the
// stream is running.
func replayOnce(ctx context.Context, roots **C.char, nroots int, since uint64, deadline time.Time, deliverDrops bool, fn func(Event) bool) (res outcome, events int, why string) {
	r := C.lu_replay_new(C.size_t(queueBytes))
	if r == nil {
		return historyFailed, 0, "allocation failed"
	}
	// (stops the stream first: no callback runs once it returns)
	defer C.lu_replay_free(r)
	if C.lu_replay_start(r, roots, C.int(nroots), C.uint64_t(since)) != 0 {
		return historyFailed, 0, "stream creation/start failed"
	}
	for {
		if ctx.Err() != nil {
			return historyFailed, events, "cancelled"
		}
		rem := time.Until(deadline)
		if rem <= 0 {
			return historyFailed, events, "history replay timed out"
		}
		var state C.int
		c := C.lu_replay_next(r, C.int64_t(min(rem, 20*time.Millisecond)), &state)
		if c == nil {
			switch state {
			case 1:
				return historyRead, events, ""
			case 2:
				return historyFailed, events, "allocation failed"
			}
			continue
		}
		data := unsafe.Slice((*byte)(unsafe.Pointer(C.lu_chunk_data(c))), int(c.size))
		res = historyRead
		for range int(c.n) {
			e := Event{ID: binary.NativeEndian.Uint64(data), Flags: binary.NativeEndian.Uint32(data[8:])}
			n := 16 + int(binary.NativeEndian.Uint32(data[12:]))
			e.Path = string(data[16:n])
			data = data[n:]
			if !deliverDrops && e.Flags&(FlagUserDropped|FlagKernelDropped) != 0 {
				res = historyDropped
				break
			}
			events++
			if !fn(e) {
				res = historyStopped
				break
			}
		}
		C.free(unsafe.Pointer(c))
		if res != historyRead {
			return res, events, ""
		}
	}
}
