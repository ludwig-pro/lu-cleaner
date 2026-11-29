//go:build !darwin

package scanctl

func background() (func() error, bool, error) { return func() error { return nil }, false, nil }

// Dataless (cloud-only) files only exist on macOS.
func datalessPolicy() (int, error) { return materializeDefault, nil }
func setDatalessPolicy(int) error  { return nil }
