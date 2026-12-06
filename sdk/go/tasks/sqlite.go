package tasks

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"time"

	_ "modernc.org/sqlite" // Register the pure-Go SQLite driver.
)

// SQLite is a durable task store. Updates are atomic and serialized by SQLite.
type SQLite[T any] struct{ db *sql.DB }

func OpenSQLite[T any](ctx context.Context, path string) (*SQLite[T], error) {
	db, err := sql.Open("sqlite", path)
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	if _, err = db.ExecContext(ctx, "CREATE TABLE IF NOT EXISTS tasks (id TEXT PRIMARY KEY, body BLOB NOT NULL)"); err != nil {
		_ = db.Close()
		return nil, err
	}
	return &SQLite[T]{db: db}, nil
}
func (s *SQLite[T]) Close() error { return s.db.Close() }
func (s *SQLite[T]) Get(ctx context.Context, id string) (Task[T], error) {
	var t Task[T]
	var b []byte
	if err := s.db.QueryRowContext(ctx, "SELECT body FROM tasks WHERE id = ?", id).Scan(&b); err != nil {
		return t, err
	}
	err := json.Unmarshal(b, &t)
	return t, err
}
func (s *SQLite[T]) Create(ctx context.Context, t Task[T]) error {
	if t.ID == "" {
		return fmt.Errorf("empty task ID")
	}
	b, err := json.Marshal(t)
	if err != nil {
		return err
	}
	_, err = s.db.ExecContext(ctx, "INSERT INTO tasks(id,body) VALUES (?,?)", t.ID, b)
	return err
}
func (s *SQLite[T]) Update(ctx context.Context, id string, f func(Task[T]) (Task[T], error)) (Task[T], error) {
	var t Task[T]
	var b []byte
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return t, err
	}
	defer func() { _ = tx.Rollback() }()
	if err = tx.QueryRowContext(ctx, "SELECT body FROM tasks WHERE id = ?", id).Scan(&b); err != nil {
		return t, err
	}
	if err = json.Unmarshal(b, &t); err != nil {
		return t, err
	}
	if terminal(t.Status) {
		return t, fmt.Errorf("terminal task")
	}
	next, err := f(t)
	if err != nil {
		return t, err
	}
	if next.ID != id {
		return t, fmt.Errorf("task ID changed")
	}
	next.LastUpdatedAt = time.Now().UTC()
	b, err = json.Marshal(next)
	if err != nil {
		return t, err
	}
	if _, err = tx.ExecContext(ctx, "UPDATE tasks SET body = ? WHERE id = ?", b, id); err != nil {
		return t, err
	}
	return next, tx.Commit()
}
