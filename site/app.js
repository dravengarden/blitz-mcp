// The page is complete without this file: it only colors code and adds copy buttons.
const TOKEN =
  /(\/\*[\s\S]*?\*\/)|("(?:\\.|[^"\\\n])*")|\b(const|for|of|await|return|declare|namespace|function|string|number)\b/g;

for (const block of document.querySelectorAll("[data-code]")) {
  const text = block.textContent;
  const parts = [];
  let end = 0;
  for (const match of text.matchAll(TOKEN)) {
    const span = document.createElement("span");
    span.className = match[1] ? "c" : match[2] ? "s" : "k";
    span.textContent = match[0];
    parts.push(text.slice(end, match.index), span);
    end = match.index + match[0].length;
  }
  block.replaceChildren(...parts, text.slice(end));
}

if (navigator.clipboard) {
  for (const button of document.querySelectorAll("[data-copy]")) {
    button.hidden = false;
    button.addEventListener("click", async () => {
      const source = document.getElementById(button.dataset.copy);
      try {
        await navigator.clipboard.writeText(source.textContent);
        button.textContent = "Copied";
      } catch {
        button.textContent = "Failed";
      }
      setTimeout(() => (button.textContent = "Copy"), 1500);
    });
  }
}
