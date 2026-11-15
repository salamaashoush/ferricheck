package provider

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
)

func TestAConfigTheServerFilledInStillMatches(t *testing.T) {
	answered := json.RawMessage(`{"url":"https://example.com","method":"GET","assertions":[{"kind":"status","value":200}],"followRedirects":true}`)
	cases := []struct {
		given string
		want  bool
	}{
		{`{"url":"https://example.com"}`, true},
		{`{"url":"https://example.com","method":"GET"}`, true},
		{`{"url":"https://example.com","assertions":[{"kind":"status","value":200}]}`, true},
		{`{"url":"https://example.org"}`, false},
		{`{"url":"https://example.com","assertions":[]}`, false},
		{`{"url":"https://example.com","timeout":5}`, false},
		{``, false},
	}
	for _, c := range cases {
		if got := configCovers(c.given, answered); got != c.want {
			t.Errorf("configCovers(%s) = %v, want %v", c.given, got, c.want)
		}
	}
}

func TestInstantsCompareAcrossFormats(t *testing.T) {
	if !sameInstant("2030-01-01T02:00:00+02:00", "2030-01-01T00:00:00Z") {
		t.Error("the same instant in two zones")
	}
	if sameInstant("2030-01-01T00:00:00Z", "2030-01-01T00:00:01Z") {
		t.Error("a second apart")
	}
}

func TestTheClientRetriesALimitAndPagesALists(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer fck_test" {
			w.WriteHeader(http.StatusUnauthorized)
			_, _ = w.Write([]byte(`{"error":{"code":"unauthenticated","message":"sign in"}}`))
			return
		}
		switch {
		case r.URL.Path == "/api/v1/orgs/acme/limited":
			if calls.Add(1) == 1 {
				w.Header().Set("Retry-After", "1")
				w.WriteHeader(http.StatusTooManyRequests)
				return
			}
			_, _ = w.Write([]byte(`{"ok":true}`))
		case r.URL.Path == "/api/v1/orgs/acme/things" && r.URL.Query().Get("cursor") == "":
			_, _ = w.Write([]byte(`{"items":[{"id":"a"}],"nextCursor":"next"}`))
		case r.URL.Path == "/api/v1/orgs/acme/things":
			_, _ = w.Write([]byte(`{"items":[{"id":"b"}],"nextCursor":null}`))
		default:
			w.WriteHeader(http.StatusNotFound)
			_, _ = w.Write([]byte(`{"error":{"code":"not_found","message":"no such thing"}}`))
		}
	}))
	defer server.Close()
	client := newClient(server.URL+"/", "fck_test", "acme")
	ctx := context.Background()

	var answer struct {
		OK bool `json:"ok"`
	}
	if err := client.do(ctx, http.MethodGet, client.orgPath("/limited"), nil, &answer); err != nil || !answer.OK {
		t.Fatalf("a limited request is sent again: %v %v", err, answer)
	}
	if calls.Load() != 2 {
		t.Fatalf("sent %d times", calls.Load())
	}

	type thing struct {
		ID string `json:"id"`
	}
	all, err := list[thing](ctx, client, client.orgPath("/things"))
	if err != nil || len(all) != 2 || all[1].ID != "b" {
		t.Fatalf("every page is read: %v %v", err, all)
	}

	err = client.do(ctx, http.MethodGet, client.orgPath("/missing"), nil, nil)
	if !IsNotFound(err) {
		t.Fatalf("a 404 is not found: %v", err)
	}
	if err.Error() != "ferricheck answered 404 (not_found): no such thing" {
		t.Fatalf("the API's words: %v", err)
	}
}
