package main

import (
	"encoding/json"
	"log"
	"os"
	"path/filepath"
	"slices"
	"sync"
	"sync/atomic"
)

func main() {
	args := os.Args[1:]
	flags := []string{"--json", "--min-size", "0", "--scan-mode", "fast"}
	if len(args) < 7 || args[0] != "artifacts" || !slices.Equal(args[len(args)-len(flags):], flags) {
		log.Fatal("expected artifacts ROOT... --json --min-size 0 --scan-mode fast")
	}
	roots := args[1 : len(args)-len(flags)]
	items := make([]result, len(roots))
	var next atomic.Int64
	var group sync.WaitGroup
	for range min(len(roots), 8) {
		group.Go(func() {
			for {
				i := int(next.Add(1)) - 1
				if i >= len(roots) {
					return
				}
				root := roots[i]
				if fi, err := os.Stat(filepath.Join(root, "package.json")); err != nil || !fi.Mode().IsRegular() {
					log.Fatal("missing package.json")
				}
				s, err := measureTree(filepath.Join(root, "node_modules"))
				if err != nil {
					log.Fatal(err)
				}
				items[i] = s
			}
		})
	}
	group.Wait()
	if err := json.NewEncoder(os.Stdout).Encode(map[string][]result{"items": items}); err != nil {
		log.Fatal(err)
	}
}
