package durations

import "testing"

func TestHalfHour(t *testing.T) {
	if got := Minutes(0.5); got != 30 {
		t.Errorf("got %v minutes, want 30", got)
	}
}
