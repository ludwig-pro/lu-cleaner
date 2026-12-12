package artifacts

import (
	"context"
	"testing"

	"github.com/ludwig-pro/lu-cleaner/internal/core"
)

// fakeCloud makes the given files look like cloud-only placeholders (only a
// File Provider can create real ones).
func fakeCloud(t *testing.T, files ...string) {
	t.Helper()
	old := cloudOnly
	t.Cleanup(func() { cloudOnly = old })
	set := map[string]bool{}
	for _, f := range files {
		set[f] = true
	}
	cloudOnly = func(_ context.Context, p string) bool { return set[p] }
}

// git reads a cloud-only .gitignore as missing: a negation it holds is lost
// and its folder looks ignored. The ignore state of what lies below it is
// unknown, so a generic output there is not proposed; dependency folders,
// which do not rely on the ignore state, still are.
func TestCloudOnlyIgnoreFileMakesGenericOutputsUnknown(t *testing.T) {
	f := newFixture(t)
	f.repo("src/app", &fakeRepo{ignored: []string{"dist/", "packages/x/build/", "node_modules/"}})
	f.file("src/app/package.json", "{}")
	f.file("src/app/dist/index.js", "x")
	f.file("src/app/node_modules/a.js", "a")
	f.file("src/app/packages/x/package.json", "{}")
	f.file("src/app/packages/x/build/index.js", "x")
	f.file("src/app/packages/x/.gitignore", "!build/\n")
	f.setup([]string{"src"}, nil)

	items, _ := f.scan()
	if items[f.path("src/app/dist")] == nil || items[f.path("src/app/packages/x/build")] == nil {
		t.Fatalf("with local ignore files both outputs are proposed: %v", f.rels(items))
	}

	// packages/x/.gitignore evicted: only what it governs becomes unknown.
	fakeCloud(t, f.path("src/app/packages/x/.gitignore"))
	items, _ = f.scan()
	if it := items[f.path("src/app/packages/x/build")]; it != nil && it.CanClean() {
		t.Errorf("build below a cloud-only .gitignore must not be proposed: %+v", it)
	}
	if it := items[f.path("src/app/dist")]; it == nil || it.Meta["git"] != "ignored" {
		t.Errorf("dist is governed by local ignore files only: %v", f.rels(items))
	}

	// The root .gitignore evicted: every generic output is unknown.
	fakeCloud(t, f.path("src/app/.gitignore"))
	items, _ = f.scan()
	for _, rel := range []string{"src/app/dist", "src/app/packages/x/build"} {
		if it := items[f.path(rel)]; it != nil && it.CanClean() {
			t.Errorf("%s must not be proposed while the root .gitignore is cloud-only: %+v", rel, it)
		}
	}
	nm := items[f.path("src/app/node_modules")]
	if nm == nil || !nm.CanClean() || nm.Risk == core.RiskNever {
		t.Errorf("node_modules does not depend on the ignore state: %+v", nm)
	}

	// info/exclude of the repository counts too.
	fakeCloud(t, f.path("src/app/.git/info/exclude"))
	items, _ = f.scan()
	if it := items[f.path("src/app/dist")]; it != nil && it.CanClean() {
		t.Errorf("dist must not be proposed while info/exclude is cloud-only: %+v", it)
	}
}

// The heavy unknown ignored folders are found through the same listing: one
// whose ignore rules could not all be read is not reported as ignored.
func TestCloudOnlyIgnoreFileHidesUnknownIgnoredFolders(t *testing.T) {
	old := ignoredMin
	ignoredMin = 32 << 10
	defer func() { ignoredMin = old }()

	f := newFixture(t)
	f.repo("src/app", &fakeRepo{ignored: []string{"output/", "tools/cache/"}})
	f.file("src/app/package.json", "{}")
	f.big("src/app/output/campaign.mp4", 64<<10)
	f.big("src/app/tools/cache/blob.bin", 64<<10)
	f.setup([]string{"src"}, nil)

	items, _ := f.scan()
	if items[f.path("src/app/output")] == nil || items[f.path("src/app/tools/cache")] == nil {
		t.Fatalf("with local ignore files both folders are reported: %v", f.rels(items))
	}
	fakeCloud(t, f.path("src/app/tools/.gitignore"))
	items, _ = f.scan()
	if items[f.path("src/app/tools/cache")] != nil {
		t.Errorf("tools/cache lies below a cloud-only .gitignore: %v", f.rels(items))
	}
	if items[f.path("src/app/output")] == nil {
		t.Errorf("output is governed by local ignore files only: %v", f.rels(items))
	}
}
