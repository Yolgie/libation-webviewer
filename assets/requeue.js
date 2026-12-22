// HTMX normally skips error responses. Only swap fragments returned by
// the requeue handler, never an HTML error page from a reverse proxy.
const form = document.querySelector(".requeue-form");
const result = document.getElementById("requeue-status");
const unknownResult = "Could not confirm the requeue. Refresh the book and check its status before trying again.";

form.addEventListener("htmx:beforeRequest", () => {
    result.textContent = "Requesting requeue…";
});
result.addEventListener("htmx:beforeSwap", (event) => {
    const { xhr } = event.detail;
    if (xhr.getResponseHeader("X-Requeue-Result") === "fragment") {
        event.detail.shouldSwap = true;
    } else {
        event.detail.shouldSwap = false;
        result.textContent = unknownResult;
    }
});
for (const name of ["htmx:sendError", "htmx:timeout", "htmx:sendAbort"]) {
    form.addEventListener(name, () => { result.textContent = unknownResult; });
}
