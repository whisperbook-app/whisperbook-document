"""Generate small wholly authored EN/FR document fixtures; no downloaded/private books."""
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZIP_STORED, ZipFile, ZipInfo

class FixtureZip(ZipFile):
    def writestr(self, name, data, compress_type=None):
        info = ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = compress_type if compress_type is not None else ZIP_STORED
        super().writestr(info, data)

ROOT = Path(__file__).parent
for lang, title, heading, intro, ending in [
    ('en', 'The garden', 'The return', 'An infor-', 'mation source.'),
    ('fr', 'Le jardin', 'Le retour', 'Une trans-', 'formation étonnante.'),
]:
    with FixtureZip(ROOT / f'authored-{lang}.epub', 'w') as z:
        z.writestr('mimetype', 'application/epub+zip', compress_type=ZIP_STORED)
        z.writestr('META-INF/container.xml', '<container><rootfiles><rootfile full-path="OPS/package/book.opf"/></rootfiles></container>', compress_type=ZIP_DEFLATED)
        z.writestr('OPS/package/book.opf', '<package><manifest><item id="front" href="../text/front.xhtml" media-type="application/xhtml+xml"/><item id="one" href="../text/chapter%20one.xhtml" media-type="application/xhtml+xml"/><item id="two" href="../text/two.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="front"/><itemref idref="one"/><itemref idref="two"/></spine></package>', compress_type=ZIP_DEFLATED)
        z.writestr('OPS/text/front.xhtml', f'<html xmlns:epub="http://www.idpf.org/2007/ops"><body><section epub:type="frontmatter"><h1>{title}</h1><p>Authored fixture 2026.</p></section><nav epub:type="toc"><ol><li>{title}</li><li>{heading}</li></ol></nav></body></html>', compress_type=ZIP_DEFLATED)
        z.writestr('OPS/text/chapter one.xhtml', f'<html xmlns:epub="http://www.idpf.org/2007/ops"><body><h1>{title}</h1><p>Élo<em>die</em> said: <q>Oui!</q></p><table><tr><th>Year</th><th>Total</th></tr><tr><td>2026</td><td>2</td></tr></table><aside epub:type="footnote"><p>Une note française.</p></aside></body></html>', compress_type=ZIP_DEFLATED)
        z.writestr('OPS/text/two.xhtml', f'<html><body><h1>{heading}</h1><p>End of the authored book.</p></body></html>', compress_type=ZIP_DEFLATED)

    objects = [b'<< /Type /Catalog /Pages 2 0 R >>', b'<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>']
    for page, content in [(3, 6), (4, 7)]:
        objects.append(f'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents {content} 0 R >>'.encode())
    objects.append(b'<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>')
    for lines in [[('Whisperbook fixture', 760), (('Chapter 1' if lang == 'en' else 'Chapitre 1'), 700), (intro, 680), ('1', 40)], [('Whisperbook fixture', 760), (ending, 700), (('Chapter 2' if lang == 'en' else 'Chapitre 2'), 660), ('Authored ending.', 640), ('2', 40)]]:
        stream = b'\n'.join(f'BT /F1 12 Tf 72 {y} Td <{text.encode("cp1252").hex()}> Tj ET'.encode() for text,y in lines)
        objects.append(f'<< /Length {len(stream)} >>\nstream\n'.encode()+stream+b'\nendstream')
    pdf = bytearray(b'%PDF-1.4\n%\xe2\xe3\xcf\xd3\n'); offsets = [0]
    for i,obj in enumerate(objects, 1):
        offsets.append(len(pdf)); pdf.extend(f'{i} 0 obj\n'.encode()+obj+b'\nendobj\n')
    xref = len(pdf); pdf.extend(f'xref\n0 {len(objects)+1}\n0000000000 65535 f \n'.encode())
    for offset in offsets[1:]: pdf.extend(f'{offset:010} 00000 n \n'.encode())
    pdf.extend(f'trailer\n<< /Size {len(objects)+1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n'.encode())
    (ROOT / f'authored-{lang}.pdf').write_bytes(pdf)

# Image-only input proves the OCR-required path, distinct from malformed/blank PDFs.
stream = b'q 144 0 0 144 72 576 cm /Im1 Do Q'
objects = [
    b'<< /Type /Catalog /Pages 2 0 R >>',
    b'<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>',
    f'<< /Length {len(stream)} >>\nstream\n'.encode() + stream + b'\nendstream',
    b'<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length 3 >>\nstream\n\xff\x00\x00\nendstream',
]
pdf = bytearray(b'%PDF-1.4\n%\xe2\xe3\xcf\xd3\n'); offsets = [0]
for i, obj in enumerate(objects, 1):
    offsets.append(len(pdf)); pdf.extend(f'{i} 0 obj\n'.encode() + obj + b'\nendobj\n')
xref = len(pdf); pdf.extend(f'xref\n0 {len(objects)+1}\n0000000000 65535 f \n'.encode())
for offset in offsets[1:]: pdf.extend(f'{offset:010} 00000 n \n'.encode())
pdf.extend(f'trailer\n<< /Size {len(objects)+1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n'.encode())
(ROOT / 'authored-image-only.pdf').write_bytes(pdf)
