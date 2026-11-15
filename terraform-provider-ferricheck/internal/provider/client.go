package provider

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// Client calls the ferricheck API as one organization, with an
// organization API key.
type Client struct {
	base string
	key  string
	org  string
	http *http.Client
	// How many times a request the API limited is sent again.
	retries int
}

// APIError is an answer outside 2xx, as the API words it.
type APIError struct {
	Status  int
	Code    string
	Message string
	Field   string
}

func (e *APIError) Error() string {
	if e.Field != "" {
		return fmt.Sprintf("ferricheck answered %d (%s): %s: %s", e.Status, e.Code, e.Field, e.Message)
	}
	return fmt.Sprintf("ferricheck answered %d (%s): %s", e.Status, e.Code, e.Message)
}

// IsNotFound says whether err is the API's 404.
func IsNotFound(err error) bool {
	var api *APIError
	return errors.As(err, &api) && api.Status == http.StatusNotFound
}

func newClient(base, key, org string) *Client {
	return &Client{
		base:    strings.TrimRight(base, "/"),
		key:     key,
		org:     org,
		http:    &http.Client{Timeout: 60 * time.Second},
		retries: 5,
	}
}

// orgPath is `rest` under the provider's organization.
func (c *Client) orgPath(rest string) string {
	return "/api/v1/orgs/" + url.PathEscape(c.org) + rest
}

// projectPath is `rest` under one of the organization's projects.
func (c *Client) projectPath(project, rest string) string {
	return c.orgPath("/projects/" + url.PathEscape(project) + rest)
}

// do sends `body` as JSON and decodes the answer into `out` when both are
// given. A 429 is waited out, as long as `Retry-After` asks, and sent
// again a few times.
func (c *Client) do(ctx context.Context, method, path string, body, out any) error {
	var payload []byte
	if body != nil {
		encoded, err := json.Marshal(body)
		if err != nil {
			return fmt.Errorf("encoding the request: %w", err)
		}
		payload = encoded
	}
	for attempt := 0; ; attempt++ {
		request, err := http.NewRequestWithContext(ctx, method, c.base+path, bytes.NewReader(payload))
		if err != nil {
			return err
		}
		request.Header.Set("Authorization", "Bearer "+c.key)
		request.Header.Set("Accept", "application/json")
		request.Header.Set("User-Agent", "terraform-provider-ferricheck")
		if payload != nil {
			request.Header.Set("Content-Type", "application/json")
		}
		response, err := c.http.Do(request)
		if err != nil {
			return fmt.Errorf("%s %s: %w", method, path, err)
		}
		data, err := io.ReadAll(response.Body)
		_ = response.Body.Close()
		if err != nil {
			return fmt.Errorf("%s %s: reading the answer: %w", method, path, err)
		}
		if response.StatusCode == http.StatusTooManyRequests && attempt < c.retries {
			wait := time.Duration(attempt+1) * time.Second
			if seconds, err := strconv.Atoi(response.Header.Get("Retry-After")); err == nil && seconds > 0 {
				wait = time.Duration(seconds) * time.Second
			}
			select {
			case <-ctx.Done():
				return ctx.Err()
			case <-time.After(wait):
			}
			continue
		}
		if response.StatusCode < 200 || response.StatusCode > 299 {
			return decodeError(response.StatusCode, data)
		}
		if out != nil && len(bytes.TrimSpace(data)) > 0 {
			if err := json.Unmarshal(data, out); err != nil {
				return fmt.Errorf("%s %s: decoding the answer: %w", method, path, err)
			}
		}
		return nil
	}
}

func decodeError(status int, data []byte) error {
	var body struct {
		Error struct {
			Code    string `json:"code"`
			Message string `json:"message"`
			Field   string `json:"field"`
		} `json:"error"`
	}
	if err := json.Unmarshal(data, &body); err != nil || body.Error.Message == "" {
		text := strings.TrimSpace(string(data))
		if len(text) > 300 {
			text = text[:300]
		}
		return &APIError{Status: status, Code: http.StatusText(status), Message: text}
	}
	return &APIError{Status: status, Code: body.Error.Code, Message: body.Error.Message, Field: body.Error.Field}
}

// list reads every page of a list, whose items it decodes into `T`.
func list[T any](ctx context.Context, c *Client, path string) ([]T, error) {
	var all []T
	cursor := ""
	for {
		page := path
		if cursor != "" {
			separator := "?"
			if strings.Contains(path, "?") {
				separator = "&"
			}
			page = path + separator + "cursor=" + url.QueryEscape(cursor)
		}
		var body struct {
			Items      []T     `json:"items"`
			NextCursor *string `json:"nextCursor"`
		}
		if err := c.do(ctx, http.MethodGet, page, nil, &body); err != nil {
			return nil, err
		}
		all = append(all, body.Items...)
		if body.NextCursor == nil || *body.NextCursor == "" {
			return all, nil
		}
		cursor = *body.NextCursor
	}
}
