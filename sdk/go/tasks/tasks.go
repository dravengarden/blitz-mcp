// Package tasks implements cooperative task state transitions.
package tasks

import (
	"context"
	"encoding/json"
	"fmt"
	"sync"
	"time"
)

type Task[T any] struct {
	ID              string         `json:"taskId"`
	CreatedAt       time.Time      `json:"createdAt"`
	LastUpdatedAt   time.Time      `json:"lastUpdatedAt"`
	TTL             *int64         `json:"ttlMs"`
	PollInterval    int64          `json:"pollIntervalMs,omitempty"`
	Error           *mcpError      `json:"error,omitempty"`
	Status          string         `json:"status"`
	CancelRequested bool           `json:"cancelRequested"`
	InputResponses  map[string]any `json:"inputResponses,omitempty"`
	InputRequests   map[string]any `json:"inputRequests,omitempty"`
	Result          T              `json:"result,omitempty"`
}
type mcpError struct {
	Code    int    `json:"code"`
	Message string `json:"message"`
}
type TaskStore[T any] interface {
	Get(context.Context, string) (Task[T], error)
	Create(context.Context, Task[T]) error
	Update(context.Context, string, func(Task[T]) (Task[T], error)) (Task[T], error)
}
type Memory[T any] struct {
	mu    sync.Mutex
	tasks map[string]Task[T]
}

func (m *Memory[T]) Get(ctx context.Context, id string) (Task[T], error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	t, ok := m.tasks[id]
	if err := ctx.Err(); err != nil {
		return t, err
	}
	if !ok {
		return t, fmt.Errorf("task not found")
	}
	return cloneTask(t)
}
func (m *Memory[T]) Create(ctx context.Context, t Task[T]) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}
	if m.tasks == nil {
		m.tasks = make(map[string]Task[T])
	}
	if _, ok := m.tasks[t.ID]; ok || t.ID == "" {
		return fmt.Errorf("invalid task ID")
	}
	copy, err := cloneTask(t)
	if err != nil {
		return err
	}
	m.tasks[t.ID] = copy
	return nil
}
func (m *Memory[T]) Update(ctx context.Context, id string, f func(Task[T]) (Task[T], error)) (Task[T], error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	t, ok := m.tasks[id]
	if err := ctx.Err(); err != nil {
		return t, err
	}
	if !ok {
		return t, fmt.Errorf("task not found")
	}
	if terminal(t.Status) {
		return t, fmt.Errorf("terminal task")
	}
	copy, err := cloneTask(t)
	if err != nil {
		return t, err
	}
	next, err := f(copy)
	if err != nil {
		return t, err
	}
	if next.ID != id {
		return t, fmt.Errorf("task ID changed")
	}
	next.LastUpdatedAt = time.Now().UTC()
	stored, err := cloneTask(next)
	if err != nil {
		return t, err
	}
	m.tasks[id] = stored
	return next, nil
}
func Transition[T any](t Task[T], action string) (Task[T], error) {
	if action == "tasks/get" {
		return t, nil
	}
	if terminal(t.Status) {
		return t, fmt.Errorf("terminal task")
	}
	switch action {
	case "cancel", "tasks/cancel":
		t.CancelRequested = true
	case "acknowledge", "cancel_ack":
		if !t.CancelRequested {
			return t, fmt.Errorf("no cancellation pending")
		}
		t.Status = "cancelled"
		t.InputRequests = nil
	case "request_input":
		if t.Status != "working" || t.CancelRequested {
			return t, fmt.Errorf("invalid input transition")
		}
		t.Status = "input_required"
	case "complete":
		if t.Status != "working" {
			return t, fmt.Errorf("invalid completion")
		}
		t.Status = "completed"
	case "fail":
		t.Status = "failed"
		t.InputRequests = nil
	default:
		return t, fmt.Errorf("unknown action")
	}
	return t, nil
}

func terminal(status string) bool {
	return status == "completed" || status == "failed" || status == "cancelled"
}

func cloneTask[T any](t Task[T]) (Task[T], error) {
	var copy Task[T]
	b, err := json.Marshal(t)
	if err != nil {
		return copy, err
	}
	err = json.Unmarshal(b, &copy)
	return copy, err
}
