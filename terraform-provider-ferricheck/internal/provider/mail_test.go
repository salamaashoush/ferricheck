package provider

import (
	"bufio"
	"net"
	"strings"
	"sync"
)

// mailSink accepts what the control plane the tests start sends over SMTP
// and keeps each message's text, so a test can follow a link that only
// travels by email.
type mailSink struct {
	address  string
	mu       sync.Mutex
	messages []string
}

func startMailSink() (*mailSink, error) {
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return nil, err
	}
	sink := &mailSink{address: listener.Addr().String()}
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			go sink.serve(conn)
		}
	}()
	return sink, nil
}

func (s *mailSink) serve(conn net.Conn) {
	defer func() { _ = conn.Close() }()
	reader := bufio.NewReader(conn)
	reply := func(line string) { _, _ = conn.Write([]byte(line + "\r\n")) }
	reply("220 acceptance mail sink")
	for {
		line, err := reader.ReadString('\n')
		if err != nil {
			return
		}
		verb := strings.ToUpper(strings.TrimSpace(line))
		switch {
		case strings.HasPrefix(verb, "DATA"):
			reply("354 end with a dot")
			var text strings.Builder
			for {
				data, err := reader.ReadString('\n')
				if err != nil {
					return
				}
				if strings.TrimRight(data, "\r\n") == "." {
					break
				}
				text.WriteString(data)
			}
			s.mu.Lock()
			s.messages = append(s.messages, unquote(text.String()))
			s.mu.Unlock()
			reply("250 queued")
		case strings.HasPrefix(verb, "QUIT"):
			reply("221 bye")
			return
		default:
			reply("250 ok")
		}
	}
}

// unquote undoes quoted-printable soft breaks and the escapes a link holds.
func unquote(text string) string {
	text = strings.ReplaceAll(text, "=\r\n", "")
	return strings.ReplaceAll(text, "=3D", "=")
}

// find answers the first message holding `marker`, and the text after it up
// to the end of its line.
func (s *mailSink) find(marker string) (string, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, message := range s.messages {
		if at := strings.Index(message, marker); at >= 0 {
			rest := message[at+len(marker):]
			end := strings.IndexAny(rest, "\r\n \"<")
			if end >= 0 {
				rest = rest[:end]
			}
			return rest, true
		}
	}
	return "", false
}
