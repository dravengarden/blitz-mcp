package v20270330

import (
	"context"
	"fmt"
)

type InterceptorHandler struct {
	Descriptor Interceptor
	Validate   func(context.Context, any) error
	Mutate     func(context.Context, any) (any, error)
}

// ApplyInterceptors applies validators first, then mutation hooks in priority
// order. No handler is run without explicit preview opt-in.
func ApplyInterceptors(ctx context.Context, enabled bool, handlers []InterceptorHandler, event, phase string, value any) (any, error) {
	if !enabled {
		return nil, fmt.Errorf("preview disabled")
	}
	byName := map[string]InterceptorHandler{}
	items := make([]Interceptor, 0, len(handlers))
	for _, h := range handlers {
		if _, ok := byName[h.Descriptor.Name]; ok {
			return nil, fmt.Errorf("duplicate interceptor")
		}
		byName[h.Descriptor.Name] = h
		items = append(items, h.Descriptor)
	}
	validators, mutators := OrderInterceptors(items, event, phase)
	for _, name := range validators {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		h := byName[name]
		if h.Validate == nil {
			return nil, fmt.Errorf("missing validator")
		}
		if err := h.Validate(ctx, value); err != nil {
			return nil, err
		}
	}
	for _, name := range mutators {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		h := byName[name]
		if h.Mutate == nil {
			return nil, fmt.Errorf("missing mutator")
		}
		next, err := h.Mutate(ctx, value)
		if err != nil {
			return nil, err
		}
		value = next
	}
	return value, nil
}
