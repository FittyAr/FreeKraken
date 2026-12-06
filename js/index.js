// Portada: galería de capturas, pestañas de instalación y botón de copiar.
const SCREENS = [
  '01-graph', '02-staging', '03-split', '04-rebase', '05-conflicts', '06-menu',
  '07-palette', '08-history', '09-blame', '10-terminal', '11-light', '12-spanish'
];

let currentIndex = 0;
let activeOS = 'unix';

function buildGallery() {
  const display = document.getElementById('gallery-display');
  const thumbs = document.getElementById('gallery-thumbnails');
  SCREENS.forEach((name, i) => {
    const slide = document.createElement('div');
    slide.className = 'gallery-slide' + (i === 0 ? ' active' : '');
    slide.innerHTML = `<img src="assets/screens/${name}.webp" width="1600" height="1000" loading="lazy" alt="">`;
    display.insertBefore(slide, display.querySelector('.gallery-nav'));

    const thumb = document.createElement('button');
    thumb.className = 'gallery-thumb' + (i === 0 ? ' active' : '');
    thumb.innerHTML = `<img src="assets/screens/${name}-thumb.webp" width="320" height="200" loading="lazy" alt="">`;
    thumb.addEventListener('click', () => showSlide(i));
    thumbs.appendChild(thumb);
  });
  document.getElementById('next-btn').addEventListener('click', () => showSlide(currentIndex + 1));
  document.getElementById('prev-btn').addEventListener('click', () => showSlide(currentIndex - 1));
  document.addEventListener('keydown', e => {
    const rect = display.getBoundingClientRect();
    if (rect.bottom < 0 || rect.top > window.innerHeight) return;
    if (e.key === 'ArrowRight') showSlide(currentIndex + 1);
    if (e.key === 'ArrowLeft') showSlide(currentIndex - 1);
  });
}

function showSlide(index, scroll = true) {
  const slides = document.querySelectorAll('.gallery-slide');
  const thumbs = document.querySelectorAll('.gallery-thumb');
  currentIndex = (index + slides.length) % slides.length;
  slides.forEach((s, i) => s.classList.toggle('active', i === currentIndex));
  thumbs.forEach((th, i) => {
    th.classList.toggle('active', i === currentIndex);
    if (i === currentIndex && scroll) {
      const strip = th.parentElement;
      strip.scrollTo({ left: th.offsetLeft - strip.clientWidth / 2 + th.clientWidth / 2, behavior: 'smooth' });
    }
  });
  const captions = translations[currentLang].gallery;
  document.getElementById('gallery-caption').textContent = captions[currentIndex][0];
  slides.forEach((s, i) => s.querySelector('img').alt = captions[i][1]);
  thumbs.forEach((th, i) => th.querySelector('img').alt = captions[i][1]);
}

function switchTab(os) {
  activeOS = os;
  for (const name of ['unix', 'windows']) {
    document.getElementById(`tab-${name}`).classList.toggle('active', os === name);
    document.getElementById(`code-${name}`).style.display = os === name ? 'block' : 'none';
  }
  document.getElementById('terminal-title').textContent = os === 'unix' ? 'install.sh' : 'install.ps1';
  resetCopyButton();
}

function resetCopyButton() {
  const btn = document.getElementById('btn-copy');
  btn.classList.remove('copied');
  btn.textContent = t('btn_copy');
}

function copyCommand() {
  const text = document.getElementById(`cmd-${activeOS}`).textContent.trim();
  const btn = document.getElementById('btn-copy');
  navigator.clipboard.writeText(text).then(() => {
    btn.classList.add('copied');
    btn.textContent = t('btn_copied');
    setTimeout(resetCopyButton, 3000);
  }).catch(err => console.error('Copy failed:', err));
}

// Quien visita desde Windows ve primero el comando de PowerShell.
if (/Windows/.test(navigator.userAgent)) {
  document.addEventListener('DOMContentLoaded', () => switchTab('windows'));
}

buildGallery();
onLanguageChange.push(() => showSlide(currentIndex, false));
