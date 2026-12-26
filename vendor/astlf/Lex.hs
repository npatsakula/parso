-- <ghc2021+->
{-# LANGUAGE Haskell2010 #-}
{-# LANGUAGE EmptyCase, PostfixOperators, TupleSections, NamedFieldPuns, BangPatterns, BinaryLiterals, HexFloatLiterals, NumericUnderscores, GADTSyntax, RankNTypes, TypeApplications, PolyKinds, ExistentialQuantification, TypeOperators, ConstraintKinds, ExplicitForAll, KindSignatures, NamedWildCards, ScopedTypeVariables, FlexibleContexts, FlexibleInstances, MultiParamTypeClasses, ConstrainedClassMethods, InstanceSigs, TypeSynonymInstances, DeriveDataTypeable, DeriveFoldable, DeriveFunctor, DeriveTraversable, StandaloneDeriving, EmptyDataDeriving, DeriveLift, DeriveGeneric #-}
-- Deleted GeneralisedNewtypeDeriving, because it is not compatible with Safe
-- Deleted ImportQualifiedPost, StandaloneKindSignatures, because they are not supported in ghc 8.8.1
{-# LANGUAGE MonoLocalBinds #-}
-- </ghc2021+->

{-# LANGUAGE LambdaCase #-}
{-# LANGUAGE ApplicativeDo #-}
{-# LANGUAGE DeriveAnyClass #-}

module Lex (LexCtorError, lexer, ContextFreeCtorError, Symbol(..), Token(..), AST, PrintError, contextFree) where

import qualified Kleene
import qualified Kleene.ERE
import qualified Kleene.DFA
import qualified Kleene.Functor
import Algebra.Lattice((/\))
import Data.Traversable(for)
import Data.Foldable(for_)
import Control.Monad(when, guard)
import Data.List(minimumBy, intercalate, elemIndex)
import Data.Function(on)
import qualified Text.Regex.Applicative
import Test.QuickCheck(Arbitrary(..), arbitraryBoundedEnum, withMaxSuccess, Property)
import Data.Maybe(catMaybes, fromJust)
import qualified Data.Map
import qualified Data.Set
import qualified CheckCFGAmbiguity
import Data.Functor((<&>))
import Text.Earley(terminal, rule, parser, fullParses)
import Control.Applicative(empty, (<|>))
import Control.Monad.Fix(mfix)
import GHC.Generics(Generic)
import Control.DeepSeq(deepseq, NFData)

data LexCtorError = LexCtorNullable | LexCtorIntersect | LexCtorMatchesWS | LexCtorWSIsNotWS | LexCtorAnotherWSProblem | LexCtorWSTooLong deriving (Eq, Show, Ord, Generic, NFData)

-- intLexer is internal API
intLexer :: (Enum c, Ord c, Bounded c) => c -> Kleene.ERE c -> [Kleene.ERE c] -> Either LexCtorError ([c] -> Maybe [(Int, [c])], [(Int, [c])] -> Maybe [c])
intLexer wsOut ws regexes = do {
  case any Kleene.nullable (ws:regexes) of {
    True -> Left LexCtorNullable; -- There is nullable regex
    False -> return ();
  };
  for_ [0 .. length regexes - 1] $ \i -> for_ [0 .. length regexes - 1] $ \j -> case i /= j && (not $ Kleene.ERE.equivalent Kleene.ERE.empty $ (regexes !! i) /\ (regexes !! j)) of {
    True -> Left LexCtorIntersect; -- Two regexes may match same input
    False -> return ();
  };
  for_ regexes $ \re -> case not $ Kleene.ERE.equivalent Kleene.ERE.empty $ (re <> Kleene.everything) /\ (ws <> Kleene.everything) of {
    True -> Left LexCtorMatchesWS; -- Some regex matches whitespace
    False -> return ();
  };
  when (not $ Kleene.match ws [wsOut]) $ Left LexCtorWSIsNotWS;
  for_ regexes $ \short -> for_ regexes $ \long -> when (not $ Kleene.ERE.equivalent Kleene.ERE.empty $ (short <> Kleene.char wsOut <> Kleene.everything) /\ long) $ Left LexCtorAnotherWSProblem;
  when (not $ Kleene.ERE.equivalent Kleene.ERE.empty $ (Kleene.char wsOut <> Kleene.anyChar <> Kleene.everything) /\ ws) $ Left LexCtorWSTooLong;
  let {
    myMatch (ere :: Kleene.ERE c) (input :: [c]) = Text.Regex.Applicative.findLongestPrefix (Kleene.Functor.toRA $ Kleene.Functor.fromRE $ Kleene.DFA.toRE $ Kleene.DFA.fromERE ere) input;
    myLex (input :: [c]) = case input of {
      [] -> Just [];
      _ -> case myMatch ws input of {
        Just (_, rest) -> myLex rest;
        Nothing -> do {
          let {
            matched = [(i, this, rest) | (i, Just (this, rest)) <- zip [0..] $ map (\ere -> myMatch ere input) regexes];
          };
          when (null matched) Nothing;
          let {
            (i, this, rest) = minimumBy (compare `on` (\(_, _, r) -> length r)) matched;
          };
          case filter (\(_, _, r) -> length r == length rest) matched of {
            [_] -> return ();
            _ -> error "Impossible";
          };
          restTokens <- myLex rest;
          return $ (i, this):restTokens;
        };
      };
    };
    myPrint (lexemes :: [(Int, [c])]) = do {
      list <- for lexemes $ \(i, s) -> do {
        guard $ i >= 0;
        guard $ i < length regexes;
        guard $ Kleene.match (regexes !! i) s;
        Just s;
      };
      return $ intercalate [wsOut] list;
    };
  };
  return (myLex, myPrint);
}

-- Exported
lexer :: (Enum c, Ord c, Bounded c, Ord t) => c -> Kleene.ERE c -> Data.Map.Map t (Kleene.ERE c) -> Either LexCtorError ([c] -> Maybe [(t, [c])], [(t, [c])] -> Maybe [c])
lexer wsOut ws regexes = case intLexer wsOut ws (Data.Map.elems regexes) of {
  Left err -> Left err;
  Right (l, p) -> Right (\input -> case l input of {
    Just tokens -> Just $ map (\(i, t) -> (Data.Map.keys regexes !! i, t)) tokens;
    Nothing -> Nothing;
  }, \tokens -> do {
    tokens2 <- for tokens (\(t, s) -> ((,s) <$>) $ elemIndex t $ Data.Map.keys regexes);
    p tokens2;
  });
}

-- $setup
-- >>> import Test.QuickCheck((===))
-- >>> import Data.Either(fromLeft, fromRight)
-- >>> import Algebra.Lattice ((\/))
-- >>> many1 re = re <> Kleene.star re
-- >>>
-- >>> :{
-- check :: (String -> Maybe [(Int, String)], [(Int, String)] -> Maybe String) -> String -> [(Int, String)] -> String -> IO ()
-- check (lex, print) str1 lexemes str2 = do {
--   when (lex str1 /= Just lexemes) $ putStrLn "fail";
--   when (print lexemes /= Just str2) $ putStrLn "fail";
--   when (lex str2 /= Just lexemes) $ putStrLn "fail";
-- }
-- :}

-- Basic tests
-- |
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.char 'a']
-- >>> check pair "" [] ""
-- >>> check pair " " [] ""
-- >>> lex "\n"
-- Nothing
-- >>> check pair "a" [(0,"a")] "a"

-- LexCtorNullable
-- |
-- >>> Left err = intLexer ' ' (Kleene.char ' ') [Kleene.star $ Kleene.char 'a']
-- >>> err
-- LexCtorNullable
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.star (Kleene.char 'a') <> Kleene.char 'a']
-- >>> check pair "aa" [(0,"aa")] "aa"
-- >>> check pair "aaa" [(0,"aaa")] "aaa"

-- LexCtorIntersect
-- |
-- >>> Left err = intLexer ' ' (Kleene.char ' ') [Kleene.char 'a' <> Kleene.anyChar, Kleene.anyChar <> Kleene.char 'b']
-- >>> err
-- LexCtorIntersect
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.char 'a' <> Kleene.anyChar, Kleene.char 'b' <> Kleene.anyChar]
-- >>> check pair "aobo" [(0,"ao"),(1,"bo")] "ao bo"
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.string "<", Kleene.string "<<"]
-- >>> check pair "<<" [(1,"<<")] "<<"
-- >>> check pair "< <" [(0,"<"),(0,"<")] "< <"
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.string "<<", Kleene.string "<"]
-- >>> check pair "<<" [(0,"<<")] "<<"
-- >>> check pair "< <" [(1,"<"),(1,"<")] "< <"

-- LexCtorMatchesWS
-- |
-- >>> Left err = intLexer ' ' (Kleene.char ' ') [Kleene.string " a"]
-- >>> err
-- LexCtorMatchesWS
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.string "a "]
-- >>> check pair " a  " [(0,"a ")] "a "
-- >>> Left err = intLexer ' ' (Kleene.string " a") [Kleene.string " b"]
-- >>> err
-- LexCtorWSIsNotWS
-- >>> Left err = intLexer ' ' (Kleene.string " a" \/ Kleene.string " ") [Kleene.string " b"]
-- >>> err
-- LexCtorMatchesWS
-- >>> Left err = intLexer ' ' (Kleene.string " ") [Kleene.string " b"]
-- >>> err
-- LexCtorMatchesWS

-- LexCtorAnotherWSProblem
-- |
-- >>> Left err = intLexer ' ' (Kleene.char ' ') [Kleene.string "a", Kleene.string "a a"]
-- >>> err
-- LexCtorAnotherWSProblem
-- >>> Right pair = intLexer ' ' (Kleene.char ' ') [Kleene.string "a", Kleene.string "'a a'", Kleene.string "'a'"]
-- >>> pair `deepseq` ()
-- ()
-- >>> Right pair = intLexer ' ' (Kleene.char ' ' \/ Kleene.char '\n' \/ (Kleene.string "--" <> Kleene.star (Kleene.char 'a') <> Kleene.char '\n')) [Kleene.string "+", Kleene.string "+--"]
-- >>> check pair "+--\n" [(1,"+--")] "+--"
-- >>> check pair "+ --\n" [(0,"+")] "+"

-- LexCtorWSTooLong
-- |
-- >>> Left err = intLexer ' ' (Kleene.string " " \/ Kleene.string " a") [Kleene.string "a"]
-- >>> err
-- LexCtorWSTooLong

-- |
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.char 'a' <> Kleene.star (Kleene.char 'a'), Kleene.char '0' <> Kleene.star (Kleene.char '0'), Kleene.char '(']
-- >>> check pair "" [] ""
-- >>> check pair "   " [] ""
-- >>> check pair "    a    " [(0,"a")] "a"
-- >>> check pair "00" [(1,"00")] "00"
-- >>> check pair "a 00" [(0,"a"),(1,"00")] "a 00"
-- >>> check pair "a00" [(0,"a"),(1,"00")] "a 00"
-- >>> lex "  a  x"
-- Nothing
-- >>> check pair "0 0" [(1,"0"),(1,"0")] "0 0"
-- >>> print [(-1,"0")]
-- Nothing
-- >>> print [(10,"0")]
-- Nothing
-- >>> print [(1,"a")]
-- Nothing
-- >>> print [(0,"a")]
-- Just "a"

-- "/*"
-- |
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.string "/", Kleene.string "*", Kleene.string "/*"]
-- >>> check pair "/*" [(2,"/*")] "/*"
-- >>> check pair "/ *" [(0,"/"),(1,"*")] "/ *"
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.string "/", Kleene.string "*", Kleene.string "/*" <> Kleene.star (Kleene.string "a") <> Kleene.string "*/"]
-- >>> check pair "/ *" [(0,"/"),(1,"*")] "/ *"
-- >>> check pair "/*" [(0,"/"),(1,"*")] "/ *"
-- >>> check pair "/*aaa*/" [(2,"/*aaa*/")] "/*aaa*/"

-- |
-- >>> Left err = intLexer ' ' Kleene.empty [Kleene.string "a"]
-- >>> err
-- LexCtorWSIsNotWS
-- >>> Left err = intLexer ' ' Kleene.eps [Kleene.string "a"]
-- >>> err
-- LexCtorNullable
-- >>> Left err = intLexer ' ' (Kleene.eps \/ Kleene.char ' ') [Kleene.string "a"]
-- >>> err
-- LexCtorNullable
-- >>> Left err = intLexer ' ' (Kleene.char 'a' \/ Kleene.char 'b') [Kleene.string "x"]
-- >>> err
-- LexCtorWSIsNotWS
-- >>> Right pair@(lex, print) = intLexer 'a' (Kleene.char 'a' \/ Kleene.char 'b') [Kleene.string "x"]
-- >>> check pair "" [] ""
-- >>> check pair "a" [] ""
-- >>> check pair "b" [] ""
-- >>> lex "c"
-- Nothing
-- >>> check pair "aa" [] ""
-- >>> check pair "ab" [] ""
-- >>> check pair "axaxa" [(0,"x"),(0,"x")] "xax"
-- >>> Left err = intLexer ' ' (Kleene.string "") [Kleene.string "a"]
-- >>> err
-- LexCtorNullable
-- >>> Left err = intLexer ' ' (Kleene.star $ Kleene.string " ") [Kleene.string "a"]
-- >>> err
-- LexCtorNullable
-- >>> Right pair@(lex, print) = intLexer ' ' ((Kleene.string "/*" <> Kleene.star (Kleene.char 'a') <> Kleene.string "*/") \/ Kleene.char ' ') [Kleene.string "a"]
-- >>> lex "/*aa"
-- Nothing
-- >>> check pair "/*aa*/" [] ""
-- >>> check pair "a/*a*/a" [(0,"a"),(0,"a")] "a a"
-- >>> Left err = intLexer ' ' (Kleene.char ' ' <> Kleene.star (Kleene.char ' ')) [Kleene.char 'a']
-- >>> err
-- LexCtorWSTooLong
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [Kleene.char 'a']
-- >>> check pair "" [] ""
-- >>> check pair " " [] ""
-- >>> check pair "  " [] ""

-- Keywords
-- |
-- >>> Left err = intLexer ' ' (Kleene.char ' ') [many1 $ Kleene.charRange 'a' 'z', Kleene.string "if"]
-- >>> err
-- LexCtorIntersect
-- >>> Right pair@(lex, print) = intLexer ' ' (Kleene.char ' ') [many1 (Kleene.charRange 'a' 'z') /\ Kleene.complement (Kleene.string "if"), Kleene.string "if"]
-- >>> check pair "a" [(0,"a")] "a"
-- >>> check pair "if" [(1,"if")] "if"
-- >>> check pair "ifa" [(0,"ifa")] "ifa"
-- >>> check pair "if if" [(1,"if"),(1,"if")] "if if"
-- >>> check pair "ifif" [(0,"ifif")] "ifif"
-- >>> print [(0,"if")]
-- Nothing
-- >>> print [(0,"a")]
-- Just "a"

data CharForTest = AA | BB | CC | DD | EE | FF | GG | HH deriving (Eq, Enum, Ord, Bounded, Show, Generic, NFData)

instance Arbitrary CharForTest where
  arbitrary = arbitraryBoundedEnum

lexer_prop :: CharForTest -> Kleene.ERE CharForTest -> [Kleene.ERE CharForTest] -> [CharForTest] -> [(Int, [CharForTest])] -> Property
lexer_prop wsOut wsIn res input ast = withMaxSuccess 100000 $ case intLexer wsOut wsIn res of {
  Left err -> err `deepseq` True;
  Right (l, p) -> (case l input of {
    Just ast2 -> case p ast2 of {
      Just s -> s `deepseq` True;
      Nothing -> False;
    };
    Nothing -> True;
  }) && (case p ast of {
    Just s -> case l s of {
      Just ast2 -> ast == ast2;
      Nothing -> False;
    };
    Nothing -> True;
  });
}

-- |
-- prop> lexer_prop

checkPermutation2 :: (Ord nt) => nt -> Data.Map.Map nt nt -> Bool
checkPermutation2 sta p = case Data.Map.lookup sta p of {
  Just next -> checkPermutation2 next $ Data.Map.delete sta p;
  Nothing -> Data.Map.null p;
}

checkPermutation :: (Ord nt) => nt -> Data.Map.Map nt nt -> Bool
checkPermutation sta p = ((Data.Set.size $ Data.Set.fromList $ map snd $ Data.Map.toList p) == Data.Map.size p) && checkPermutation2 sta p

-- |
-- prop> checkPermutation 0 (Data.Map.fromList [(0,1),(1,0)]) === True
-- prop> checkPermutation 0 (Data.Map.fromList [(0,1),(1,0),(2,2)]) === False
-- prop> checkPermutation 0 (Data.Map.fromList [(0,1),(1,1)]) === False

data ContextFreeCtorError = ContextFreeCtorNTsAreNotUnique | ContextFreeCtorProdsAreNotUnique | ContextFreeCtorNTNotFound | ContextFreeCtorStartNotFound | ContextFreeCtorNoNTs | ContextFreeCtorNothingInSingleNT | ContextFreeCtorNoNothing | ContextFreeCtorLinkContainsInfo | ContextFreeCtorLinkPointsOutside | ContextFreeCtorThereShouldBeExactlyOneNTInLink | ContextFreeCtorNotLoop | ContextFreeCtorWrongCount | ContextFreeCtorEmptyLang | ContextFreeCtorAmbiguous deriving (Eq, Ord, Show)

data Symbol empty payloadName nt = E empty | P payloadName | N nt deriving (Eq, Ord, Show)
data Token empty payload = Empty empty | Payload payload deriving (Eq, Ord, Show)
data AST payload node prod = Terminal payload | NonTerminal node prod [AST payload node prod] deriving (Eq, Ord, Show)

data PrintError = PNodeNotFound | PWrongNode | PBadPayload | PNoPayload | PNoNT | PTooMany | PNoProd | PTerminal deriving (Eq, Ord, Show)

{-
a `elem` parse s ==> isRight (print a)
print a == Right s ==> a `elem` parse s
-}
contextFree :: forall node nt prod empty payloadName payload. (Ord node, Ord nt, Ord prod, Ord empty, Ord payloadName) => Data.Map.Map node (Data.Map.Map nt (Data.Map.Map (Maybe prod) [Symbol empty payloadName nt])) -> (payload -> payloadName) -> nt -> Int -> Either ContextFreeCtorError ([Token empty payload] -> [AST payload node prod], AST payload node prod -> Either PrintError [Token empty payload])
contextFree grammar convert start count = do {
  when ((Data.Set.size $ Data.Set.unions $ fmap Data.Map.keysSet grammar) /= (sum $ fmap Data.Map.size grammar)) $ Left ContextFreeCtorNTsAreNotUnique;
  for_ grammar $ \nodeNTs -> do {
    when ((length $ catMaybes $ Data.Set.toList $ Data.Set.unions $ fmap Data.Map.keysSet nodeNTs) /= (length $ catMaybes $ concat $ fmap Data.Map.keys nodeNTs)) $ Left ContextFreeCtorProdsAreNotUnique;
  };
  do {
    let {
      allNTs = Data.Set.unions $ fmap Data.Map.keysSet grammar;
    };
    for_ grammar $ \nodeNTs -> do {
      for_ nodeNTs $ \prods -> do {
        for_ prods $ \prod -> do {
          for_ prod $ \case {
            N nt -> when (Data.Set.notMember nt allNTs) $ Left ContextFreeCtorNTNotFound;
            _ -> return ();
          };
        };
      };
    };
    when (Data.Set.notMember start allNTs) $ Left ContextFreeCtorStartNotFound;
  };
  for_ grammar $ \nodeNTs -> case length nodeNTs of {
    0 -> Left ContextFreeCtorNoNTs;
    1 -> for_ nodeNTs $ \theOnlyNT -> when (Data.Map.member Nothing theOnlyNT) $ Left ContextFreeCtorNothingInSingleNT;
    _ -> do {
      permutation <- for nodeNTs $ \nt -> case Data.Map.lookup Nothing nt of {
        Nothing -> Left ContextFreeCtorNoNothing;
        Just prod -> do {
          when ([() | P _ <- prod] /= []) $ Left ContextFreeCtorLinkContainsInfo;
          case [nt2 | N nt2 <- prod] of {
            [nt2] -> do {
              when (Data.Map.notMember nt2 nodeNTs) $ Left ContextFreeCtorLinkPointsOutside;
              return nt2;
            };
            _ -> Left ContextFreeCtorThereShouldBeExactlyOneNTInLink;
          };
        };
      };
      when (not $ checkPermutation (fst $ Data.Map.findMin permutation) permutation) $ Left ContextFreeCtorNotLoop;
    };
  };
  do {
    let {
      cfgForChecking = Data.Map.unions $ grammar <&> \nodeNTs -> nodeNTs <&> \prods -> Data.Map.elems prods <&> \prod -> prod <&> \case {
        E e -> CheckCFGAmbiguity.T $ Left e;
        P payloadName -> CheckCFGAmbiguity.T $ Right payloadName;
        N nt -> CheckCFGAmbiguity.N nt;
      };
    };
    case CheckCFGAmbiguity.checkAmbiguity cfgForChecking start count of {
      CheckCFGAmbiguity.WrongCount -> Left ContextFreeCtorWrongCount;
      CheckCFGAmbiguity.NTNotFound -> error "Impossible";
      CheckCFGAmbiguity.NoStart -> error "Impossible";
      CheckCFGAmbiguity.EmptyLang -> Left ContextFreeCtorEmptyLang;
      CheckCFGAmbiguity.Ambiguous -> Left ContextFreeCtorAmbiguous;
      CheckCFGAmbiguity.SeemsUnambiguous -> Right ();
    };
  };
  return ((fst .) $ fullParses $ parser $ do {
    fixedGrammar <- mfix $ \mfixNTs -> sequence $ concat $ Data.Map.toList grammar <&> \(node, nodeNTs) -> Data.Map.toList nodeNTs <&> \(ntName, prods) -> ((ntName,) <$>) $ rule $ foldl (<|>) empty $ Data.Map.toList prods <&> \(prodName, prod) -> do {
      asts <- (catMaybes <$>) $ sequenceA $ prod <&> \case {
        E e -> terminal $ \case {
          Empty tok -> if tok == e then Just Nothing else Nothing;
          Payload _ -> Nothing;
        };
        P payloadName -> terminal $ \case {
          Empty _ -> Nothing;
          Payload payload -> if convert payload == payloadName then Just $ Just $ Terminal payload else Nothing;
        };
        N nt -> Just <$> fromJust (lookup nt mfixNTs);
      };
      pure $ case prodName of {
        Just realProdName -> NonTerminal node realProdName asts;
        Nothing -> case asts of {
          [ast] -> ast;
          _ -> error "Impossible";
        };
      };
    };
    return $ fromJust $ lookup start fixedGrammar;
  }, let {
    myPrintList :: [Symbol empty payloadName nt] -> [AST payload node prod] -> Either PrintError [Token empty payload];
    myPrintList (E e : restProd) asts = (Empty e :) <$> myPrintList restProd asts;
    myPrintList (P payloadName : restProd) (Terminal payload : restASTs) = do {
      case convert payload == payloadName of {
        True -> return ();
        False -> Left PBadPayload;
      };
      (Payload payload :) <$> myPrintList restProd restASTs;
    };
    myPrintList (P _ : _) _ = Left PNoPayload;
    myPrintList (N nt : restProd) (NonTerminal node prodName asts : restASTs) = do {
      tokens1 <- myPrint nt (node, prodName, asts);
      tokens2 <- myPrintList restProd restASTs;
      return $ tokens1 ++ tokens2;
    };
    myPrintList (N _ : _) _ = Left PNoNT;
    myPrintList [] [] = return [];
    myPrintList [] _ = Left PTooMany;

    myPrint :: nt -> (node, prod, [AST payload node prod]) -> Either PrintError [Token empty payload];
    myPrint nt (node, prodName, asts) = do {
      nodeNTs <- case Data.Map.lookup node grammar of {
        Just nodeNTs -> return nodeNTs;
        Nothing -> Left PNodeNotFound;
      };
      prods <- case Data.Map.lookup nt nodeNTs of {
        Just prods -> return prods;
        Nothing -> Left PWrongNode;
      };
      when (notElem prodName $ catMaybes $ concat $ fmap Data.Map.keys nodeNTs) $ Left PNoProd;
      case Data.Map.lookup (Just prodName) prods of {
        Just prod -> myPrintList prod asts;
        Nothing -> case Data.Map.lookup Nothing prods of {
          Just prod -> (concat <$>) $ for prod $ \case {
            E e -> return [Empty e];
            P _ -> error "Impossible";
            N nt2 -> myPrint nt2 (node, prodName, asts);
          };
          Nothing -> error "Impossible";
        };
      };
    };
  } in \case {
    Terminal _ -> Left PTerminal;
    NonTerminal node prod asts -> myPrint start (node, prod, asts);
  });
}

{- $
>>> fl = Data.Map.fromList

>>> :{
Right (parse, print) = contextFree (fl [("expr", fl [
    ("term", fl [
      (Just "id", [P "id"]),
      (Nothing, [E "(", N "expr", E ")"])
    ]),
    ("product", fl [
      (Nothing, [N "term"]),
      (Just "times", [N "product", E "*", N "term"])
    ]),
    ("expr", fl [
      (Nothing, [N "product"]),
      (Just "plus", [N "expr", E "+", N "product"])
    ])
  ])]) (\_ -> "id") "expr" 10
:}

>>> :{
parse [Payload "a", Empty "+", Payload "a", Empty "*", Payload "a"] ==
[NonTerminal "expr" "plus" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "times" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "id" [Terminal "a"]]]]
:}
True

>>> :{
parse [Payload "a", Empty "+", Empty "(", Payload "a", Empty "*", Payload "a", Empty ")"] ==
[NonTerminal "expr" "plus" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "times" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "id" [Terminal "a"]]]]
:}
True

>>> parse [Payload "a", Empty "+", Empty "(", Payload "a", Empty "*", Payload "a"]
[]

>>> :{
print (NonTerminal "expr" "plus" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "times" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "id" [Terminal "a"]]]) ==
Right [Payload "a", Empty "+", Payload "a", Empty "*", Payload "a"]
:}
True

>>> :{
print (NonTerminal "expr" "times" [NonTerminal "expr" "plus" [NonTerminal "expr" "id" [Terminal "a"], NonTerminal "expr" "id" [Terminal "a"]], NonTerminal "expr" "id" [Terminal "a"]]) ==
Right [Empty "(", Payload "a", Empty "+", Payload "a", Empty ")", Empty "*", Payload "a"]
:}
True
-}
