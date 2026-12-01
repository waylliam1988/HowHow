const system = matchMedia('(prefers-color-scheme: dark)');
const allowed = ['light','dark','system'];
export function preference() { try { const value=localStorage.getItem('howhow.theme');return value && allowed.includes(value)?value:'system'; } catch{return 'system';} }
export function applyTheme() { const value=preference();document.documentElement.toggleAttribute('data-howhow-dark-theme',value==='dark'||value==='system'&&system.matches);document.body?.toggleAttribute('data-howhow-dark-theme',document.documentElement.hasAttribute('data-howhow-dark-theme')); }
/** @param {string} value */
export function setTheme(value) { if(!allowed.includes(value))return;localStorage.setItem('howhow.theme',value);applyTheme();window.dispatchEvent(new Event('howhow-theme')); }
applyTheme();system.addEventListener('change',()=>{if(preference()==='system'){applyTheme();window.dispatchEvent(new Event('howhow-theme'));}});window.addEventListener('storage',event=>{if(event.key==='howhow.theme'){applyTheme();window.dispatchEvent(new Event('howhow-theme'));}});
if(!document.body)document.addEventListener('DOMContentLoaded',applyTheme,{once:true});
