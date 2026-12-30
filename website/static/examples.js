function filterExamples(filters) {
  const select = filters.querySelector("select");
  const rows = document.querySelectorAll(".example-list li");

  function update() {
    const concept = new URLSearchParams(location.search).get("concept");
    select.value = concept || "";
    if (select.selectedIndex < 0) select.value = "";
    let count = 0;
    for (const row of rows) {
      row.hidden = !!select.value && !row.querySelector(`[data-concept="${select.value}"]`);
      if (!row.hidden) count++;
    }
    for (const link of filters.querySelectorAll("a")) {
      if (link.dataset.concept === select.value) link.setAttribute("aria-current", "true");
      else link.removeAttribute("aria-current");
    }
    filters.querySelector("output").textContent = count + (count === 1 ? " example" : " examples");
  }

  function choose(concept) {
    history.pushState(null, "", concept ? "?concept=" + concept : location.pathname);
    update();
  }

  select.addEventListener("change", () => choose(select.value));
  document.addEventListener("click", event => {
    const link = event.target.closest("a[data-concept]");
    if (!link || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    choose(link.dataset.concept);
    if (!filters.contains(link)) filters.scrollIntoView({block: "nearest"});
  });
  window.addEventListener("popstate", update);
  update();
  filters.hidden = false;
}

function diagramControls(graph) {
  const viewport = graph.querySelector(".viewport");
  const image = viewport.querySelector("img");
  const controls = graph.querySelector(".zoom");
  const slider = controls.querySelector("input");
  const steps = controls.querySelectorAll("[data-step]");
  const expand = controls.querySelector(".expand");
  const fullscreen = controls.querySelector(".fullscreen");

  function zoom(percent) {
    // Keep the same point in the middle as the image grows.
    const x = (viewport.scrollLeft + viewport.clientWidth / 2) / viewport.scrollWidth;
    const y = (viewport.scrollTop + viewport.clientHeight / 2) / viewport.scrollHeight;
    slider.value = percent;
    const label = slider.value + "%";
    controls.querySelector("output").textContent = label;
    image.style.width = image.style.height = label;
    viewport.scrollLeft = viewport.scrollWidth * x - viewport.clientWidth / 2;
    viewport.scrollTop = viewport.scrollHeight * y - viewport.clientHeight / 2;
    viewport.classList.toggle("pan", slider.value !== slider.min);
    for (const button of steps) {
      button.disabled = button.dataset.step < 0 ? slider.value === slider.min :
        button.dataset.step > 0 && slider.value === slider.max;
    }
  }

  slider.addEventListener("input", () => zoom(slider.valueAsNumber));
  for (const button of steps) {
    const step = Number(button.dataset.step);
    button.addEventListener("click", () => zoom(step ? slider.valueAsNumber + step : 100));
  }
  expand?.addEventListener("click", () => {
    const expanded = graph.closest(".example-flow").classList.toggle("expanded");
    expand.setAttribute("aria-expanded", String(expanded));
    expand.textContent = expanded ? "Collapse" : "Expand";
    graph.scrollIntoView({block: "nearest"});
  });
  if (document.fullscreenEnabled) {
    fullscreen.hidden = false;
    fullscreen.addEventListener("click", () => {
      if (document.fullscreenElement) document.exitFullscreen();
      else graph.requestFullscreen();
    });
  }

  // Touch and keyboard users scroll the viewport directly.
  viewport.addEventListener("pointerdown", event => {
    if (event.pointerType !== "mouse" || event.button !== 0 || slider.value === slider.min) return;
    viewport.setPointerCapture(event.pointerId);
    const x = viewport.scrollLeft + event.clientX;
    const y = viewport.scrollTop + event.clientY;
    viewport.onpointermove = move => viewport.scrollTo(x - move.clientX, y - move.clientY);
  });
  viewport.addEventListener("lostpointercapture", () => { viewport.onpointermove = null; });
  controls.hidden = false;
}

const filters = document.querySelector(".filters");
if (filters) filterExamples(filters);
const graph = document.querySelector(".graph");
if (graph) diagramControls(graph);

for (const button of document.querySelectorAll("[data-copy]")) {
  const code = document.querySelector(button.dataset.copy);
  const label = button.textContent;
  button.hidden = false;
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = "Copied";
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = "Copy selected text";
    }
    setTimeout(() => { button.textContent = label; }, 2000);
  });
}
