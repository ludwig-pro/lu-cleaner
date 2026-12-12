//go:build darwin && cgo

package fsevents

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"
)

// burst creates n files in dir (spread over sub-directories) and returns
// their paths.
func burst(t *testing.T, dir string, n int) map[string]bool {
	t.Helper()
	want := make(map[string]bool, n)
	for i := range n {
		sub := filepath.Join(dir, fmt.Sprintf("d%02d", i%50))
		if i < 50 {
			if err := os.Mkdir(sub, 0o755); err != nil {
				t.Fatal(err)
			}
		}
		p := filepath.Join(sub, fmt.Sprintf("f%06d", i))
		if err := os.WriteFile(p, nil, 0o644); err != nil {
			t.Fatal(err)
		}
		want[p] = true
	}
	return want
}

// The events of a replay cross a bounded queue: a history much bigger than
// the queue is delivered whole, while it is being read.
func TestReplayStreamsThroughABoundedQueue(t *testing.T) {
	requireSupported(t)
	if testing.Short() {
		t.Skip("creates 20 000 files")
	}
	old := queueBytes
	queueBytes = 16 << 10 // about a hundred events
	t.Cleanup(func() { queueBytes = old })
	dir := realTempDir(t)
	since := syncID(t)
	want := burst(t, dir, 20_000)
	seen := map[string]bool{}
	events, slowed := 0, false
	ok := Changes(context.Background(), []string{dir}, since, 60*time.Second, func(e Event) bool {
		events++
		if events == 500 && !slowed {
			slowed = true
			time.Sleep(300 * time.Millisecond) // the queue fills up: the callback waits
		}
		if want[e.Path] {
			seen[e.Path] = true
		}
		return true
	})
	if !ok {
		t.Fatal("replay failed")
	}
	if len(seen) != len(want) {
		t.Errorf("%d of %d created files reported (%d events)", len(seen), len(want), events)
	}
}

// fn stops a replay in the middle of the history: the stream is torn down
// while the callback may be waiting for room in the queue.
func TestReplayStoppedInTheMiddle(t *testing.T) {
	requireSupported(t)
	old := queueBytes
	queueBytes = 4 << 10
	t.Cleanup(func() { queueBytes = old })
	dir := realTempDir(t)
	since := syncID(t)
	burst(t, dir, 2_000)
	syncID(t)
	n := 0
	if !Replay(context.Background(), []string{dir}, since, 30*time.Second, func(Event) bool {
		n++
		return n < 100
	}) {
		t.Fatal("a stopped replay reports ok")
	}
	if n != 100 {
		t.Errorf("fn called %d times after asking to stop at 100", n)
	}
	ctx, cancel := context.WithCancel(context.Background())
	n = 0
	if Replay(ctx, []string{dir}, since, 30*time.Second, func(Event) bool {
		if n++; n == 100 {
			cancel()
		}
		return true
	}) {
		t.Error("a replay cancelled in the middle must report ok=false")
	}
}

// Replays of different roots run at the same time.
func TestReplaysInParallel(t *testing.T) {
	requireSupported(t)
	dirs := make([]string, 4)
	wants := make([]map[string]bool, len(dirs))
	for i := range dirs {
		dirs[i] = realTempDir(t)
	}
	since := syncID(t)
	for i, d := range dirs {
		wants[i] = burst(t, d, 300)
	}
	var wg sync.WaitGroup
	errs := make([]string, len(dirs))
	for i, d := range dirs {
		wg.Add(1)
		go func() {
			defer wg.Done()
			seen := map[string]bool{}
			ok := Changes(context.Background(), []string{d}, since, 30*time.Second, func(e Event) bool {
				if !coveredBy(e.Path, []string{d}) {
					errs[i] = "event of another root: " + e.Path
				}
				if wants[i][e.Path] {
					seen[e.Path] = true
				}
				return true
			})
			if !ok || len(seen) != len(wants[i]) {
				errs[i] = fmt.Sprintf("ok=%v, %d of %d files reported", ok, len(seen), len(wants[i]))
			}
		}()
	}
	wg.Wait()
	for i, e := range errs {
		if e != "" {
			t.Errorf("replay %d: %s", i, e)
		}
	}
}
