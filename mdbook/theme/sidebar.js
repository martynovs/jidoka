// mdBook adds the active page's heading tree on DOMContentLoaded, before this listener.
document.addEventListener('DOMContentLoaded', () => {
  const chapter = document.querySelector('#mdbook-sidebar .chapter > li > span > a.active');
  const prefix = chapter?.querySelector('strong[aria-hidden]');
  if (!prefix) return;

  const outline = chapter.parentElement.nextElementSibling;
  if (!outline?.classList.contains('on-this-page')) return;

  let index = 0;
  for (const link of outline.querySelectorAll(':scope > ol > li > span > .header-in-summary')) {
    index++;

    // Keep the title and its outline entry in sync without changing the anchor.
    const heading = document.getElementById(decodeURIComponent(link.hash.slice(1)));
    for (const title of [link, heading?.querySelector('a.header')]) {
      if (!title) continue;
      const first = title.firstChild;
      if (first?.nodeType === Node.TEXT_NODE) first.data = first.data.replace(/^\d+\.\s+/, '');
      const number = document.createElement('strong');
      number.setAttribute('aria-hidden', 'true');
      number.textContent = `${prefix.textContent}${index}.`;
      title.prepend(number, ' ');
    }
  }
});
