package api

import (
	"encoding/json"
	"testing"
)

func TestDuration(t *testing.T) {
	got, err := json.Marshal(Duration{Minutes: 30})
	if err != nil || string(got) != `{"minutes":30}` {
		t.Fatalf("got %s, error %v", got, err)
	}
}
