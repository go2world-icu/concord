//go:build ios

package main

/*
#include <stdlib.h>
*/
import "C"

import "github.com/sagernet/tailscale/net/netmon"

//export cts_set_default_interface
func cts_set_default_interface(name *C.char, length C.size_t) {
	if name == nil {
		return
	}
	netmon.UpdateLastKnownDefaultRouteInterface(C.GoStringN(name, C.int(length)))
}
