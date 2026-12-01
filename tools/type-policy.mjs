import path from 'node:path';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
import { hasDynamicJSDoc } from './jsdoc-policy.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const projects = process.argv.length > 2 ? process.argv.slice(2) : ['tsconfig.json', 'tsconfig.node.json'];
/** @type {Set<string>} */
const failures = new Set([]);

/** @param {ts.Node} node */
const ownCode = node => !/[\\/]node_modules[\\/]/.test(node.getSourceFile().fileName);

/** @param {ts.TypeChecker} checker @param {ts.Type} type @param {Set<ts.Type>} seen @returns {boolean} */
function containsAny(checker, type, seen) {
  if (type.flags & ts.TypeFlags.Any) return true;
  if (seen.has(type)) return false;
  seen.add(type);
  if (type.isUnionOrIntersection()) return type.types.some(part => containsAny(checker, part, seen));
  if (type.flags & ts.TypeFlags.Object && isReference(type)) {
    if (checker.getTypeArguments(type).some(part => containsAny(checker, part, seen))) return true;
  }
  for (const member of checker.getPropertiesOfType(type)) {
    const declaration = member.declarations?.find(ownCode);
    if (declaration && containsAny(checker, checker.getTypeOfSymbolAtLocation(member, declaration), seen)) return true;
  }
  return checker.getIndexInfosOfType(type).some(index => index.declaration && ownCode(index.declaration)
    && containsAny(checker, index.type, seen));
}

/** @param {ts.Type} type @returns {type is ts.TypeReference} */
function isReference(type) {
  return 'objectFlags' in type && typeof type.objectFlags === 'number' && !!(type.objectFlags & ts.ObjectFlags.Reference);
}

/** @param {ts.Node} node */
function isValue(node) {
  if (!ts.isExpression(node) || node.kind === ts.SyntaxKind.ImportKeyword) return false;
  const parent = node.parent;
  if (ts.isBindingElement(parent) && parent.propertyName === node) return false;
  if (ts.isPropertyAccessExpression(parent) && parent.name === node) return false;
  if (ts.isPropertyAssignment(parent) && parent.name === node && !ts.isComputedPropertyName(node)) return false;
  if ((ts.isCallExpression(parent) || ts.isNewExpression(parent)) && parent.expression === node) return false;
  if (ts.isBinaryExpression(parent) && parent.left === node && parent.operatorToken.kind === ts.SyntaxKind.EqualsToken) return false;
  // Platform namespace members and calls are checked at their points of use.
  return !(ts.isPropertyAccessExpression(parent) && parent.expression === node &&
    ts.isIdentifier(node) && ['JSON', 'Object', 'Array', 'Reflect'].includes(node.text));
}

for (const config of projects) {
  const filename = path.resolve(root, config);
  const loaded = ts.readJsonConfigFile(filename, ts.sys.readFile);
  const options = ts.parseJsonSourceFileConfigFileContent(loaded, ts.sys, path.dirname(filename));
  if (options.errors.length) throw new Error(ts.formatDiagnosticsWithColorAndContext(options.errors, {
    getCurrentDirectory: () => root, getCanonicalFileName: value => value, getNewLine: () => '\n',
  }));
  const program = ts.createProgram(options.fileNames, options.options);
  const checker = program.getTypeChecker();
  /** @type {Map<ts.Type, boolean>} */
  const verdicts = new Map([]);

  for (const source of program.getSourceFiles()) {
    if (!ownCode(source)) continue;
    if (/[\\/]ui[\\/]assets[\\/]/.test(source.fileName) && !source.isDeclarationFile) continue;
    const relative = path.relative(root, source.fileName);
    const negativeFixture = relative.replaceAll('\\', '/') === 'tests/frontend/contracts.check.mjs';
    if (/^\s*(?:\/\/|\/\*+|\*)\s*@ts-(?:ignore|nocheck)\b/m.test(source.text) ||
        (!negativeFixture && /^\s*(?:\/\/|\/\*+|\*)\s*@ts-expect-error\b/m.test(source.text))) {
      failures.add(`${relative}: prohibited type checking suppression`);
    }
    if (hasDynamicJSDoc(source.text)) failures.add(`${relative}: explicit dynamic JSDoc type`);

    /** @param {ts.Node} node @param {string} message */
    function report(node, message) {
      const { line, character } = source.getLineAndCharacterOfPosition(node.getStart(source));
      failures.add(`${relative}:${line + 1}:${character + 1}: ${message}`);
    }

    /** @param {ts.Node} node */
    function visit(node) {
      if (ts.isTypeNode(node)) {
        if (node.kind === ts.SyntaxKind.AnyKeyword || node.kind === ts.SyntaxKind.JSDocAllType) report(node, 'explicit dynamic type');
        node.forEachChild(visit);
        return;
      }
      if (ts.isAsExpression(node) || ts.isTypeAssertionExpression(node) || ts.isNonNullExpression(node)) report(node, 'unchecked assertion');
      if (ts.isParenthesizedExpression(node)) {
        const tag = ts.getJSDocTypeTag(node);
        if (tag && tag.typeExpression.type.getText(source) !== 'const') report(node, 'unchecked JSDoc assertion');
      }
      if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) return;
      if (!source.isDeclarationFile && isValue(node)) {
        const type = checker.getTypeAtLocation(node);
        let dynamic = verdicts.get(type);
        if (dynamic === undefined) {
          dynamic = containsAny(checker, type, new Set());
          verdicts.set(type, dynamic);
        }
        if (dynamic) report(node, `dynamic value ${node.getText(source).slice(0, 70)}`);
      }
      node.forEachChild(visit);
    }
    visit(source);
  }
}
if (failures.size) {
  console.error([...failures].join('\n'));
  process.exitCode = 1;
} else {
  console.log('Type policy passed');
}
