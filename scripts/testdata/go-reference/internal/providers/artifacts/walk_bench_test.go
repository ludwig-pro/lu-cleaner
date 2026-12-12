package artifacts

import (
	"fmt"
	"os"
	"path/filepath"
	"testing"

	"github.com/ludwig-pro/lu-cleaner/internal/core"
	"github.com/ludwig-pro/lu-cleaner/internal/scanctl"
)

func BenchmarkSourceWalk(b *testing.B) {
	home := b.TempDir()
	root := filepath.Join(home, "source")
	for i := range 96 {
		dir := filepath.Join(root, fmt.Sprintf("package-%04d", i))
		if err := os.MkdirAll(dir, 0700); err != nil {
			b.Fatal(err)
		}
		for j := range 48 {
			if err := os.WriteFile(filepath.Join(dir, fmt.Sprintf("module-%04d.ts", j)), nil, 0600); err != nil {
				b.Fatal(err)
			}
		}
	}
	env := &core.Env{Home: home, Roots: []string{root}, ExplicitRoots: true, MaxDepth: 8}
	l, _, _ := scanctl.Resolve("eco", "")
	c := scanctl.New(l)
	defer c.Close()
	ctx := scanctl.With(b.Context(), c)
	p := New()
	b.ReportAllocs()
	for b.Loop() {
		s := p.newScan(ctx, env, func(it *core.Item) { b.Error(it.ID) })
		s.setupRoots()
		s.walker.runRoots(s.roots)
		if len(s.visited) != 97 {
			b.Fatal(len(s.visited))
		}
	}
}
