package main

import (
	"os"
	"os/exec"
	"slices"
	"strings"
	"testing"
)

func TestTheIOSBuildLinksOnlyTheTailscaleFeaturesThisLibraryChose(t *testing.T) {
	enabled := strings.Fields("BakedRoots C2N Conn25 DNS Health IPNBus NATTraversal OAuthKey " +
		"PeerAPIClient PeerAPIServer PortMapper RouteCheck Serve TailnetLock UDPTransport " +
		"UseExitNode UseRoutes")
	packages := strings.Fields("c2n condlite/expvar oauthkey portmapper")
	raw, err := os.ReadFile("omit-tags.txt")
	if err != nil {
		t.Fatal(err)
	}
	tags := strings.Join(strings.Fields(string(raw)), ",")
	const feature = "github.com/sagernet/tailscale/feature/"
	cmd := exec.Command("go", "list", "-deps", "-tags", tags,
		"-f", "{{.ImportPath}}\\t{{.Dir}}\\t{{join .GoFiles \"\\t\"}}", ".")
	cmd.Env = append(os.Environ(), "GOOS=ios", "GOARCH=arm64", "CGO_ENABLED=1", "GOTOOLCHAIN=local")
	cmd.Stderr = os.Stderr
	out, err := cmd.Output()
	if err != nil {
		t.Fatal(err)
	}
	var gotEnabled, gotPackages []string
	for _, line := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		fields := strings.Split(line, "\t")
		name, ok := strings.CutPrefix(fields[0], feature)
		switch {
		case !ok || strings.HasPrefix(name, "condregister"):
		case name == "buildfeatures":
			gotEnabled = enabledFeatures(t, fields[1], fields[2:])
		default:
			gotPackages = append(gotPackages, name)
		}
	}
	slices.Sort(gotEnabled)
	slices.Sort(gotPackages)
	if !slices.Equal(gotEnabled, enabled) {
		t.Errorf("features the iOS build enables:\n got %v\nwant %v", gotEnabled, enabled)
	}
	if !slices.Equal(gotPackages, packages) {
		t.Errorf("feature packages the iOS build links:\n got %v\nwant %v", gotPackages, packages)
	}
}
