// Package tasks implements cooperative task state transitions.
package tasks

import (
	"context"
	"fmt"
	"sync"
)

type Task[T any] struct {
	ID              string `json:"taskId"`
	Status          string `json:"status"`
	CancelRequested bool   `json:"cancelRequested"`
	Result          T      `json:"result,omitempty"`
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
	return t, nil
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
	m.tasks[t.ID] = t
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
	next, err := f(t)
	if err != nil {
		return t, err
	}
	if next.ID != id {
		return t, fmt.Errorf("task ID changed")
	}
	m.tasks[id] = next
	return next, nil
}
func Transition[T any](t Task[T], action string) (Task[T], error) {
	if t.Status == "completed" || t.Status == "failed" || t.Status == "cancelled" {
		return t, fmt.Errorf("terminal task")
	}
	switch action {
	case "cancel":
		t.CancelRequested = true
	case "acknowledge":
		if !t.CancelRequested {
			return t, fmt.Errorf("no cancellation pending")
		}
		t.Status = "cancelled"
	case "complete":
		t.Status = "completed"
	case "fail":
		t.Status = "failed"
	default:
		return t, fmt.Errorf("unknown action")
	}
	return t, nil
}
