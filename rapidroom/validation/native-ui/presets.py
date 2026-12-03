"""Flat Styles search, hover, Amount and preset creation through public UI."""
import time
from PIL import ImageChops


def run_preset_checks(smoke, wait_for, baseline):
    def shortcut(code, key, ctrl=False, shift=False, alt=False):
        smoke.execute("""document.activeElement?.blur();
          document.dispatchEvent(new KeyboardEvent('keydown',{bubbles:true,cancelable:true,
            code:arguments[0],key:arguments[1],ctrlKey:arguments[2],shiftKey:arguments[3],
            altKey:arguments[4]}));return true;""", [code,key,ctrl,shift,alt])

    # Ctrl+Shift+N became upstream's New Video Project; saving a preset moved to Ctrl+Alt+P.
    shortcut('KeyP','p',True,False,True)
    wait_for(lambda: smoke.execute("return !!document.querySelector('[role=dialog] input');"), 'Ctrl+Alt+P opens new preset dialog from Develop')
    smoke.capture('preset-create-dialog')
    # Cancel through the modal's public button. The global shortcut helper blurs
    # inputs, so dispatching Escape through it would navigate back to Library.
    smoke.execute("""const dialog=document.querySelector('[role=dialog]');
      const button=dialog && [...dialog.querySelectorAll('button')].find(e=>e.textContent.trim()==='Cancel');
      if(button)button.click();return true;""")
    wait_for(lambda: smoke.execute("return !document.querySelector('[role=dialog]');"), 'preset dialog cancels')
    wait_for(lambda: smoke.execute("return [...document.querySelectorAll('svg')].some(e=>e.getBoundingClientRect().width>500 && e.getBoundingClientRect().height>300);"), 'preset dialog cancellation retains Develop photo')
    cancelled=smoke.stable_preview('preset-dialog-cancel')
    if ImageChops.difference(smoke.crop(baseline),smoke.crop(cancelled)).getbbox() is not None:
        raise RuntimeError('Preset dialog cancellation changed photo pixels')
    smoke.step('global preset creation cancels in Develop without changing pixels')
    wait_for(lambda: smoke.execute("return !!document.querySelector('input[aria-label=\"Search presets or groups\"]');"), 'preset browser visible')

    def search(query):
        smoke.execute("""const e=document.querySelector('input[aria-label="Search presets or groups"]');
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(e,arguments[0]);
          e.dispatchEvent(new Event('input',{bubbles:true}));return true;""",[query])
        time.sleep(.2)

    # Built-ins are now flat; the retired Color/Punch stock group must not be
    # an implicit fixture. Use a different Style from the Teal lifecycle suite,
    # so clicking an already-active row does not merely toggle its expansion.
    # User-owned folder persistence is checked in styles.py.
    search('textured clouds')
    wait_for(lambda: smoke.execute("return document.body.innerText.includes('Vivid Rainbow') && !document.body.innerText.includes('Neon Night');"), 'description search filters flat Styles')
    search('Vivid Rainbow')
    row="[...document.querySelectorAll('[data-tooltip]')].find(e=>e.dataset.tooltip==='Deep blue skies, textured clouds and bright warm colour. Best with daylight travel, rooftops and people.')?.closest('[role=button]')"
    wait_for(lambda: smoke.execute('return !!('+row+');'), 'name search finds flat Style')
    smoke.execute('const row='+row+";row.scrollIntoView({block:'center'});row.dispatchEvent(new MouseEvent('mouseover',{bubbles:true}));return true;")
    hovered=smoke.stable_preview('preset-hover')
    if ImageChops.difference(smoke.crop(baseline),smoke.crop(hovered)).getbbox() is None:
        raise RuntimeError('Preset hover did not change photo')
    smoke.execute('const row='+row+";row.dispatchEvent(new MouseEvent('mouseout',{bubbles:true,relatedTarget:document.body}));return true;")
    restored=smoke.stable_preview('preset-hover-cancel')
    if ImageChops.difference(smoke.crop(baseline),smoke.crop(restored)).getbbox() is not None:
        raise RuntimeError('Preset hover cancellation changed pixels')
    smoke.step('flat Style name/description search and owned hover preview cancel exactly')
    smoke.execute('const row='+row+';row.click();return true;')
    applied=smoke.stable_preview('preset-applied')
    if ImageChops.difference(smoke.crop(baseline),smoke.crop(applied)).getbbox() is None:
        raise RuntimeError('Preset apply did not change pixels')
    smoke.execute("""document.querySelector('button[data-bench-id="undo"]').click();return true;""")
    restored=smoke.stable_preview('preset-undo')
    if ImageChops.difference(smoke.crop(baseline),smoke.crop(restored)).getbbox() is not None:
        raise RuntimeError('One Undo failed to restore preset pixels')
    smoke.step('preset click creates one Undo step restoring exact pixels')
    smoke.execute('const row='+row+';row.click();return true;')
    wait_for(lambda: smoke.slider('Amount')['value']==100, 'preset Amount starts at100')
    smoke.drag('Amount',0)
    restored=smoke.stable_preview('preset-amount-zero')
    if ImageChops.difference(smoke.crop(baseline),smoke.crop(restored)).getbbox() is not None:
        raise RuntimeError('Preset Amount0 does not restore before-preset pixels')
    smoke.step('preset Amount0 restores before-preset pixels')
    smoke.execute("document.querySelector('[data-applied-style=\"rapidroom-style:vivid-atlas\"] button[aria-label^=\"Remove Style\"]').click();return true;")
    smoke.execute("""document.querySelector('[data-tab-id="layout-tab-adjustments"]').click();return true;""")
    wait_for(lambda: smoke.execute("return document.body.innerText.includes('Exposure');"), 'return to Develop controls')

    from styles import run_styles_checks
    run_styles_checks(smoke, wait_for, baseline)
