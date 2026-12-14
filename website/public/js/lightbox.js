// Click a screenshot in the docs to see it full size; click again or press Esc to close.
document.addEventListener('click', (e) => {
  const img = e.target.closest('.sl-markdown-content img');
  if (!img || img.closest('a')) return;
  const box = document.createElement('div');
  box.className = 'kx-lightbox';
  box.setAttribute('role', 'dialog');
  box.setAttribute('aria-label', img.alt || 'Image');
  const big = document.createElement('img');
  big.src = img.currentSrc || img.src;
  big.alt = img.alt;
  box.appendChild(big);
  const close = () => {
    box.remove();
    document.removeEventListener('keydown', onKey);
  };
  const onKey = (ev) => { if (ev.key === 'Escape') close(); };
  box.addEventListener('click', close);
  document.addEventListener('keydown', onKey);
  document.body.appendChild(box);
});
