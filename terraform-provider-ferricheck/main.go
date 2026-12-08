// Command terraform-provider-ferricheck serves the ferricheck provider to
// Terraform over the plugin protocol.
package main

import (
	"context"
	"flag"
	"log"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"

	"github.com/salamaashoush/ferricheck/terraform-provider-ferricheck/internal/provider"
)

// Set by the release build.
var version = "dev"

//go:generate go tool tfplugindocs generate --provider-name ferricheck

func main() {
	var debug bool
	flag.BoolVar(&debug, "debug", false, "serve for a debugger, printing what Terraform needs to attach")
	flag.Parse()
	err := providerserver.Serve(context.Background(), provider.New(version), providerserver.ServeOpts{
		Address: "registry.terraform.io/salamaashoush/ferricheck",
		Debug:   debug,
	})
	if err != nil {
		log.Fatal(err)
	}
}
