# Memory budget

The Document `scripts/budget-memory` opens: a fenced block in every
language markaround-highlight has a grammar for (`Lang::ALL`, and PHP
both with and without `<?php`), so every grammar is built, plus a list,
a quote, a table and *inline* `code`.

- a list item
- another, with **bold** text
  1. and a nested one

> A quote, with `code` in it.

| Name | Value |
| ---- | ----: |
| one  |     1 |
| two  |     2 |

```bash
for f in *.md; do echo "$f"; done
```

```c
int main(void) { return 0; }
```

```cpp
std::vector<int> v{1, 2, 3};
```

```csharp
var list = new List<int> { 1, 2 };
```

```css
body { color: #333; }
```

```diff
-old line
+new line
```

```dockerfile
FROM debian:stable
RUN apt-get update
```

```go
func main() { fmt.Println("hi") }
```

```html
<p>Hi</p>
<script>let a = 1;</script>
<style>p { margin: 0; }</style>
```

```java
class A { int x = 1; }
```

```javascript
const add = (a, b) => a + b;
```

```json
{ "key": [1, 2, true] }
```

```kotlin
fun main() = println("hi")
```

```lua
local t = { x = 1 }
```

```make
all: build
	cargo build
```

```mermaid
flowchart TD
    A[Start] --> B{Ready?}
    B -->|yes| C[Draw]
    B -->|no| A
```

```php
<?php echo "tagged"; ?>
```

```php
echo "bare";
```

```python
def f(x): return x * 2
```

```ruby
def f(x) = x * 2
```

```rust
fn main() { let v: Vec<u8> = vec![]; }
```

```sql
SELECT id, name FROM users WHERE id = 1;
```

```swift
let x: Int = 1
```

```toml
[package]
name = "x"
```

```tsx
const A = () => <div>{1}</div>;
```

```typescript
let n: number = 1;
```

```xml
<root a="1"><child/></root>
```

```yaml
key: [1, 2]
```

The end.
