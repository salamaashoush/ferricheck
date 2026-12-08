package provider

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
)

var protoV6ProviderFactories = map[string]func() (tfprotov6.ProviderServer, error){
	"ferricheck": providerserver.NewProtocol6WithError(New("test")()),
}

// TestMain starts a control plane for the acceptance tests when they run
// (TF_ACC) and none is named (FERRICHECK_URL): FERRICHECK_SERVER_BIN, a
// `ferricheck-server`, serving on a free port against
// FERRICHECK_ACC_DATABASE_URL, with an organization, a project `web` and an
// admin API key of its own.
func TestMain(m *testing.M) {
	stop := func() {}
	if os.Getenv("TF_ACC") != "" && os.Getenv("FERRICHECK_URL") == "" {
		var err error
		stop, err = startControlPlane()
		if err != nil {
			fmt.Fprintln(os.Stderr, "starting the control plane:", err)
			os.Exit(1)
		}
	}
	code := m.Run()
	stop()
	os.Exit(code)
}

func startControlPlane() (func(), error) {
	binary := os.Getenv("FERRICHECK_SERVER_BIN")
	database := os.Getenv("FERRICHECK_ACC_DATABASE_URL")
	if binary == "" || database == "" {
		return nil, fmt.Errorf("set FERRICHECK_URL, or FERRICHECK_SERVER_BIN and FERRICHECK_ACC_DATABASE_URL to start one")
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return nil, err
	}
	address := listener.Addr().String()
	_ = listener.Close()
	base := "http://" + address
	operatorKey, err := enterpriseKey()
	if err != nil {
		return nil, err
	}
	mail, err := startMailSink()
	if err != nil {
		return nil, err
	}
	server := exec.Command(binary, "serve")
	server.Env = append(os.Environ(),
		"DATABASE_URL="+database,
		"FERRICHECK_BIND="+address,
		"FERRICHECK_PUBLIC_URL="+base,
		"FERRICHECK_SECRET_KEY="+secretKey,
		"FERRICHECK_SMTP_URL=smtp://"+mail.address,
		"FERRICHECK_AUTH_ATTEMPTS=100000",
		// The operator's organization is on the Enterprise plan: the
		// resources only it carries are tested there.
		"FERRICHECK_OPERATOR_ORG="+enterpriseOrg,
		"FERRICHECK_OPERATOR_API_KEY="+operatorKey,
	)
	var output bytes.Buffer
	server.Stdout = &output
	server.Stderr = &output
	if err := server.Start(); err != nil {
		return nil, err
	}
	stop := func() {
		_ = server.Process.Signal(os.Interrupt)
		done := make(chan struct{})
		go func() { _ = server.Wait(); close(done) }()
		select {
		case <-done:
		case <-time.After(15 * time.Second):
			_ = server.Process.Kill()
		}
	}
	deadline := time.Now().Add(120 * time.Second)
	for {
		response, err := http.Get(base + "/readyz")
		if err == nil {
			_ = response.Body.Close()
			if response.StatusCode == http.StatusOK {
				break
			}
		}
		if time.Now().After(deadline) {
			stop()
			return nil, fmt.Errorf("the control plane did not become ready:\n%s", output.String())
		}
		time.Sleep(250 * time.Millisecond)
	}
	org, key, email, cookie, err := bootstrap(base)
	if err != nil {
		stop()
		return nil, fmt.Errorf("%w\n%s", err, output.String())
	}
	if err := makeOwner(base, binary, database, mail, email); err != nil {
		stop()
		return nil, fmt.Errorf("%w\n%s", err, output.String())
	}
	_ = os.Setenv("FERRICHECK_ACC_OWNER_COOKIE", cookie)
	_ = os.Setenv("FERRICHECK_URL", base)
	_ = os.Setenv("FERRICHECK_ORG", org)
	_ = os.Setenv("FERRICHECK_API_KEY", key)
	_ = os.Setenv("FERRICHECK_ACC_ENTERPRISE_ORG", enterpriseOrg)
	_ = os.Setenv("FERRICHECK_ACC_ENTERPRISE_KEY", operatorKey)
	return stop, nil
}

// enterpriseOrg is the organization, of the control plane the tests start,
// on the Enterprise plan: its operator's.
const enterpriseOrg = "enterprise-acc"

// enterpriseKey is an API key in the shape the server accepts as the
// operator's declared key.
func enterpriseKey() (string, error) {
	raw := make([]byte, 32)
	if _, err := rand.Read(raw); err != nil {
		return "", err
	}
	return "fck_" + hex.EncodeToString(raw), nil
}

// enterpriseProvider configures the provider for the Enterprise
// organization, for the resources only that plan carries.
func enterpriseProvider() string {
	return fmt.Sprintf(`
provider "ferricheck" {
  org     = %q
  api_key = %q
}
`, os.Getenv("FERRICHECK_ACC_ENTERPRISE_ORG"), os.Getenv("FERRICHECK_ACC_ENTERPRISE_KEY"))
}

// secretKey is the control plane's operator key in these tests.
const secretKey = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="

// makeOwner makes the person who signed up an owner of the Enterprise
// organization, as the operator grants anyone a role there: on the host,
// for an address that is verified. The verification link comes by mail.
func makeOwner(base, binary, database string, mail *mailSink, email string) error {
	deadline := time.Now().Add(60 * time.Second)
	var token string
	for {
		found, ok := mail.find("/verify-email?token=")
		if ok {
			token = found
			break
		}
		if time.Now().After(deadline) {
			return fmt.Errorf("no verification mail reached the sink")
		}
		time.Sleep(250 * time.Millisecond)
	}
	encoded, _ := json.Marshal(map[string]string{"token": token})
	request, _ := http.NewRequestWithContext(context.Background(), http.MethodPost, base+"/api/v1/auth/verify-email", bytes.NewReader(encoded))
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Origin", base)
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		return err
	}
	_ = response.Body.Close()
	if response.StatusCode > 299 {
		return fmt.Errorf("verifying the address answered %d", response.StatusCode)
	}
	grant := exec.Command(binary, "operator", "grant", email, "--role", "owner")
	// On the host the command runs in a replica, with the control plane's
	// environment: its key seals the mail a change of owners may send.
	grant.Env = append(os.Environ(), "DATABASE_URL="+database, "FERRICHECK_OPERATOR_ORG="+enterpriseOrg,
		"FERRICHECK_SECRET_KEY="+secretKey, "FERRICHECK_PUBLIC_URL="+base)
	if said, err := grant.CombinedOutput(); err != nil {
		return fmt.Errorf("granting the owner role: %w: %s", err, said)
	}
	return nil
}

// bootstrap signs someone up, makes their organization with a project
// `web`, and an admin key for it, answering the organization, the key, the
// person's address and their session.
func bootstrap(base string) (string, string, string, string, error) {
	cookie := ""
	send := func(path string, body any, out any) error {
		encoded, _ := json.Marshal(body)
		request, _ := http.NewRequestWithContext(context.Background(), http.MethodPost, base+path, bytes.NewReader(encoded))
		request.Header.Set("Content-Type", "application/json")
		request.Header.Set("Origin", base)
		if cookie != "" {
			request.Header.Set("Cookie", cookie)
		}
		response, err := http.DefaultClient.Do(request)
		if err != nil {
			return err
		}
		defer func() { _ = response.Body.Close() }()
		if response.StatusCode > 299 {
			var text bytes.Buffer
			_, _ = text.ReadFrom(response.Body)
			return fmt.Errorf("%s answered %d: %s", path, response.StatusCode, text.String())
		}
		if set := response.Header.Get("Set-Cookie"); set != "" && cookie == "" {
			cookie = strings.SplitN(set, ";", 2)[0]
		}
		if out != nil {
			return json.NewDecoder(response.Body).Decode(out)
		}
		return nil
	}
	email := fmt.Sprintf("terraform-%d@example.com", time.Now().UnixNano())
	if err := send("/api/v1/auth/signup", map[string]string{
		"name": "Salama", "email": email, "password": "correct horse battery",
	}, nil); err != nil {
		return "", "", "", "", err
	}
	var org struct {
		Slug string `json:"slug"`
	}
	if err := send("/api/v1/orgs", map[string]any{
		"name": "Acme", "project": map[string]string{"name": "Web", "slug": "web"},
	}, &org); err != nil {
		return "", "", "", "", err
	}
	var key struct {
		Token string `json:"token"`
	}
	if err := send("/api/v1/orgs/"+org.Slug+"/api-keys", map[string]any{"name": "terraform", "role": "admin"}, &key); err != nil {
		return "", "", "", "", err
	}
	return org.Slug, key.Token, email, cookie, nil
}

func preCheck(t *testing.T) {
	t.Helper()
	for _, name := range []string{"FERRICHECK_URL", "FERRICHECK_API_KEY", "FERRICHECK_ORG"} {
		if os.Getenv(name) == "" {
			t.Fatalf("%s is not set", name)
		}
	}
}
