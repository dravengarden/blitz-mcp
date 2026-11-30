declare namespace api {
  namespace customers {
    /** One customer by id. */
    function get(input: { id: string }): Promise<{ country: string; created: string; id: string; name: string; tier: "free" | "pro" | "enterprise" } | null>;
    /** Customers filtered by country and tier, paged by cursor. */
    function find(input: { country?: string; cursor?: string; limit?: number; tier?: "free" | "pro" | "enterprise" }): Promise<{ items: Array<{ country: string; created: string; id: string; name: string; tier: "free" | "pro" | "enterprise" }>; next_cursor: string | null }>;
  }
  namespace orders {
    /** One order with its lines. */
    function get(input: { id: string }): Promise<{ lines: Array<{ product_id: string; qty: number; unit_cents: number }>; order: { created: string; customer_id: string; id: string; status: "paid" | "shipped" | "refunded" | "cancelled" } } | null>;
    /** Orders filtered by customer, status and created date range (inclusive, YYYY-MM-DD), paged by cursor. */
    function find(input: { created_from?: string; created_to?: string; cursor?: string; customer_id?: string; limit?: number; status?: "paid" | "shipped" | "refunded" | "cancelled" }): Promise<{ items: Array<{ created: string; customer_id: string; id: string; status: "paid" | "shipped" | "refunded" | "cancelled" }>; next_cursor: string | null }>;
    /** Count orders matching the same filters as orders.find. */
    function count(input: { created_from?: string; created_to?: string; customer_id?: string; status?: "paid" | "shipped" | "refunded" | "cancelled" }): Promise<{ count: number }>;
    /** Lines of many orders at once (up to 200 order ids). */
    function lines(input: { order_ids: string[] }): Promise<{ items: Array<{ order_id: string; product_id: string; qty: number; unit_cents: number }> }>;
  }
  namespace payments {
    /** Payments filtered by order, method and paid date range, paged by cursor. */
    function find(input: { cursor?: string; limit?: number; method?: "card" | "bank" | "wallet"; order_id?: string; paid_from?: string; paid_to?: string }): Promise<{ items: Array<{ amount_cents: number; id: string; method: "card" | "bank" | "wallet"; order_id: string; paid: string }>; next_cursor: string | null }>;
  }
  namespace products {
    /** Products filtered by category, paged by cursor. */
    function find(input: { category?: string; cursor?: string; limit?: number }): Promise<{ items: Array<{ category: string; id: string; name: string; price_cents: number }>; next_cursor: string | null }>;
  }
  namespace tickets {
    /** Support tickets whose subject or body contains the text, paged by cursor. */
    function search(input: { cursor?: string; limit?: number; text: string }): Promise<{ items: Array<{ body: string; customer_id: string; id: string; opened: string; order_id: string; subject: string }>; next_cursor: string | null }>;
  }
}
