//! A restart cuts the batch of one lane while it is handed to a Claude-served
//! general, and another lane waits (#2035 with #2052). What is proven unsent is
//! tried again, once; what may have arrived is not, and ends by order; nothing
//! holds any lane without an incident that says which order ends it.
